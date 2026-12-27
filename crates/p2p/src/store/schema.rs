//! The append-only IndexedDB layout. A step belongs to the version that first needs it.
//! The web host applies the steps of each missed version in its version-change transaction.

use serde_json::{Value, json};

use super::Table;
use Table::*;

pub type Path = &'static [&'static str];

#[derive(Debug, Clone, Copy)]
pub enum Step {
    Create(Table, Path),
    Index(Table, &'static str, Path),
    Multi(Table, &'static str, &'static str),
    RebuildSearch,
}

use Step::*;

pub const SCHEMA: &[&[Step]] = &[
    &[
        Create(Identity, &["id"]),
        Create(Contacts, &["ik"]),
        Index(Contacts, "state", &["state"]),
        Create(Meta, &[]),
    ],
    &[
        Create(Rooms, &["id"]),
        Index(Rooms, "peer", &["peer"]),
        Create(Events, &["id"]),
        Index(Events, "room_sort", &["room", "sortKey"]),
        Index(Events, "room_type_sort", &["room", "type", "sortKey"]),
        Index(Events, "room_target", &["room", "target"]),
        Index(Events, "room_reply", &["room", "reply"]),
        Index(Events, "room_seq", &["room", "seq"]),
        Create(Children, &["parent", "child"]),
        Create(Outbox, &["id"]),
        Index(Outbox, "room", &["room"]),
    ],
    &[
        Multi(Events, "att", "atts"),
        Multi(Events, "file", "files"),
        Create(Blobs, &["h"]),
        Index(Blobs, "created", &["created"]),
        Create(BlobParts, &["h", "block"]),
        Create(BlobHashes, &["h", "page"]),
    ],
    &[
        Index(Events, "room_chan_sort", &["room", "chan", "sortKey"]),
        Index(Events, "room_state", &["room", "state"]),
        Index(Events, "room_dseq", &["room", "sender", "dseq"]),
        Create(Idents, &["ik"]),
        Create(Codes, &["hash"]),
        Index(Codes, "room", &["room"]),
    ],
    &[Index(Events, "room_aseq", &["room", "aseq"])],
    &[Create(Dropped, &["id"]), Index(Dropped, "room", &["room"])],
    &[Index(
        Events,
        "room_sender_sort",
        &["room", "sender", "sortKey"],
    )],
    &[
        Index(Events, "room_thread_sort", &["room", "thread", "sortKey"]),
        Create(Search, &[]),
        RebuildSearch,
    ],
    &[
        Create(Scheduled, &["id"]),
        Index(Scheduled, "key", &["key"]),
        Index(Scheduled, "next", &["next"]),
    ],
    &[
        Create(Reports, &["id"]),
        Index(Reports, "room", &["room"]),
        Index(Reports, "from", &["from"]),
    ],
    &[Index(Events, "room_copy", &["room", "copyReceipt", "type"])],
    &[Create(Kept, &["id"]), Index(Kept, "room", &["room"])],
    &[
        // Resetting an identity reuses its database, but never its mailbox.
        Create(LetterObjects, &["owner", "id"]),
        Create(LetterBox, &["owner", "id"]),
        Index(LetterBox, "thread", &["owner", "cid"]),
        Multi(LetterBox, "file", "files"),
        Create(LetterThreads, &["owner", "cid"]),
        Index(LetterThreads, "owner", &["owner"]),
        Create(LetterOutbox, &["owner", "id", "peer"]),
        Index(LetterOutbox, "peer", &["owner", "peer", "status"]),
        Index(LetterOutbox, "thread", &["owner", "cid"]),
        Multi(LetterOutbox, "file", "files"),
    ],
];

fn key_path(path: Path) -> Value {
    match path {
        [] => Value::Null,
        [one] => json!(one),
        _ => json!(path),
    }
}

impl Step {
    pub fn json(&self) -> Value {
        match *self {
            Create(table, path) => json!({"create": table.name(), "path": key_path(path)}),
            Index(table, name, path) => {
                json!({"table": table.name(), "index": name, "path": key_path(path), "multi": false})
            }
            Multi(table, name, field) => {
                json!({"table": table.name(), "index": name, "path": field, "multi": true})
            }
            RebuildSearch => {
                json!({"put": Meta.name(), "key": "search", "value": {"v": 1, "done": false, "at": ""}})
            }
        }
    }
}

pub fn upgrades() -> Vec<Vec<Value>> {
    SCHEMA
        .iter()
        .map(|version| version.iter().map(Step::json).collect())
        .collect()
}

impl Table {
    pub fn path(self) -> Path {
        SCHEMA
            .iter()
            .copied()
            .flatten()
            .find_map(|step| match step {
                Create(table, path) if *table == self => Some(*path),
                _ => None,
            })
            .expect("every table has a create step")
    }

    pub fn index(self, index: &str) -> Option<&'static Step> {
        SCHEMA.iter().copied().flatten().find(|step| {
            matches!(step,
            Index(table, name, _) | Multi(table, name, _) if *table == self && *name == index)
        })
    }
}
