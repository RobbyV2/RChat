//! Block hashes come from a holder, either in a small-file offer or one
//! page at a time. They may be used only after checking the complete root.
use super::blocks;
use crate::proto::{
    bytes::{b64u, bytes_of},
    canonical::int_at_least,
    hashing::{HASH_PAGE, blob_root_of, block_count},
};
use serde_json::{Value, json};

const HASH: usize = 32;

/// A page is read from the storage row containing the first requested block.
pub fn page(size: u64, data: &[u8], from: u32, limit: usize) -> Option<Value> {
    if !blocks::fits(size) || limit == 0 {
        return None;
    }
    let offset = from as usize % HASH_PAGE;
    let left = block_count(size).checked_sub(u64::from(from))? as usize;
    let n = limit.min(HASH_PAGE - offset).min(left);
    let range = offset * HASH..(offset + n) * HASH;
    let hashes = data
        .get(range)?
        .as_chunks::<HASH>()
        .0
        .iter()
        .map(|hash| b64u(hash))
        .collect::<Vec<_>>();
    Some(json!({"blocks": hashes, "more": n < left}))
}

pub fn credit(raw: &Value) -> Option<u32> {
    Some(int_at_least(raw, 1)?.min(64) as u32)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    More,
    Complete,
    Mismatch,
    Denied,
    Unavailable,
    Malformed,
}

pub struct Metadata {
    root: String,
    size: u64,
    limit: usize,
    hashes: Vec<u8>,
    state: Answer,
}

impl Metadata {
    pub fn new(root: &str, size: u64, limit: usize) -> Option<Self> {
        if !blocks::fits(size) || size == 0 || limit == 0 {
            return None;
        }
        bytes_of::<HASH>(root)?;
        Some(Self {
            root: root.to_owned(),
            size,
            limit: limit.min(HASH_PAGE),
            // Grow only as answers arrive. An advertised size alone never
            // requires allocating space for the whole hash table.
            hashes: Vec::new(),
            state: Answer::More,
        })
    }

    pub fn offset(&self) -> u32 {
        (self.hashes.len() / HASH) as u32
    }

    pub fn receive(&mut self, answer: &Value) -> Answer {
        if self.state == Answer::More {
            self.state = self.read(answer).unwrap_or(Answer::Malformed);
        }
        self.state
    }

    fn read(&mut self, answer: &Value) -> Option<Answer> {
        if answer["t"] == "blob_no" {
            return Some(if answer["why"] == "denied" {
                Answer::Denied
            } else {
                Answer::Unavailable
            });
        }
        if answer["t"] != "blob_meta_ok"
            || answer["h"].as_str()? != self.root
            || int_at_least(&answer["from"], 0)? != i64::from(self.offset())
        {
            return None;
        }
        if int_at_least(&answer["size"], 0)? as u64 != self.size {
            return Some(Answer::Mismatch);
        }
        let hashes = answer["blocks"].as_array()?;
        let count = block_count(self.size);
        let end = u64::from(self.offset()) + hashes.len() as u64;
        if hashes.is_empty()
            || hashes.len() > self.limit
            || end > count
            || (answer["more"] == true) != (end < count)
        {
            return None;
        }
        for hash in hashes {
            self.hashes
                .extend_from_slice(&bytes_of::<HASH>(hash.as_str()?)?);
        }
        if end < count {
            return Some(Answer::More);
        }
        (blob_root_of(self.size, &self.hashes) == self.root).then_some(Answer::Complete)
    }

    pub fn verified(self) -> Option<Vec<u8>> {
        (self.state == Answer::Complete).then_some(self.hashes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::hashing::BLOCK;

    #[test]
    fn storage_pages_end_at_the_row_boundary() {
        let data = vec![32; HASH_PAGE * HASH];
        let size = (HASH_PAGE as u64 + 1) * BLOCK;
        let first = HASH_PAGE as u32 - 1;
        let result = page(size, &data, first, 2).unwrap();
        assert_eq!(result, json!({"blocks":[b64u(&[32; HASH])], "more":true}));
        assert_eq!(
            page(size, &data[..HASH], first + 1, 2).unwrap()["more"],
            false
        );
        assert!(page(size, &data[..HASH - 1], first + 1, 2).is_none());
        assert!(page(size, &data, first + 3, 2).is_none());
        assert!(page(size, &data, first, 0).is_none());
    }

    #[test]
    fn checked_hashes_are_released_only_at_the_correct_root() {
        let size = BLOCK + 7;
        let flat = [[1; HASH], [2; HASH]].concat();
        let root = blob_root_of(size, &flat);
        let first = json!({"t":"blob_meta_ok","h":root,"size":size,"from":0,
            "blocks":[b64u(&flat[..HASH])],"more":true});
        let second = json!({"t":"blob_meta_ok","h":root,"size":size,"from":1,
            "blocks":[b64u(&flat[HASH..])],"more":false});
        let start = || Metadata::new(&root, size, 1).unwrap();
        let mut book = start();
        assert_eq!(book.receive(&first), Answer::More);
        assert_eq!(book.offset(), 1);
        assert_eq!(book.receive(&second), Answer::Complete);
        assert_eq!(book.verified(), Some(flat));
        let mut book = start();
        assert_eq!(book.receive(&first), Answer::More);
        assert_eq!(book.receive(&first), Answer::Malformed);
        assert_eq!(book.receive(&second), Answer::Malformed);
        assert!(book.verified().is_none());
        for (key, value) in [
            ("h", json!("other")),
            ("from", json!(1)),
            ("blocks", json!([])),
            ("blocks", json!(["bad"])),
            ("blocks", json!([b64u(&[1; HASH]), b64u(&[2; HASH])])),
            ("more", json!(false)),
        ] {
            let mut bad = first.clone();
            bad[key] = value;
            assert_eq!(start().receive(&bad), Answer::Malformed);
        }
        let mut book = start();
        book.receive(&first);
        let mut bad = second;
        bad["blocks"] = first["blocks"].clone();
        assert_eq!(book.receive(&bad), Answer::Malformed);
        assert!(book.verified().is_none());
        let mut wrong_size = first;
        wrong_size["size"] = json!(size + 1);
        assert_eq!(start().receive(&wrong_size), Answer::Mismatch);
    }

    #[test]
    fn unavailable_and_denied_are_distinct_from_malformed_answers() {
        let root = b64u(&[17; HASH]);
        for (why, state) in [
            ("busy", Answer::Unavailable),
            ("missing", Answer::Unavailable),
            ("denied", Answer::Denied),
        ] {
            let mut table = Metadata::new(&root, 1 << 46, HASH_PAGE).unwrap();
            assert_eq!(table.hashes.capacity(), 0);
            assert_eq!(table.receive(&json!({"t":"blob_no","why":why})), state);
            assert!(table.verified().is_none());
        }
        assert_eq!(credit(&json!(1)), Some(1));
        assert_eq!(credit(&json!(100)), Some(64));
        assert_eq!(credit(&json!(1.5)), None);
        assert_eq!(credit(&json!(0)), None);
    }
}
