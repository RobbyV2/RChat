//! The single-disk ZIP subset used by packages/plugin/src/package_writer.ts
//! and apps/web/app/lib/packages/archive.ts. Nothing is extracted to disk.
use super::package::digest;
use flate2::{Crc, Decompress, FlushDecompress, Status};
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

const MIB: usize = 1024 * 1024;
pub(super) const PACKED: usize = 20 * MIB;

pub(super) struct Archive {
    pub manifest: Vec<u8>,
    pub signature: Option<Vec<u8>>,
    pub hashes: BTreeMap<String, String>,
    pub worker: Zeroizing<Vec<u8>>,
    pub wasm: Option<Zeroizing<Vec<u8>>>,
}

fn limit(name: &str) -> Option<usize> {
    if name.split('/').any(|part| {
        part.is_empty()
            || part.ends_with('.')
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.@+-".contains(&b))
    }) {
        return None;
    }
    Some(match name {
        "manifest.json" | "BUILD.json" | "SIGNATURE" => 64 * 1024,
        "worker.js" => 8 * MIB,
        "page.js" => return None,
        "sync.js" => MIB,
        "styles.css" => 256 * 1024,
        _ if !name.contains('/') || name.starts_with("assets/") => 16 * MIB,
        _ => return None,
    })
}

fn short(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn word(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

struct Entry<'a> {
    name: &'a str,
    packed: &'a [u8],
    size: usize,
    deflate: bool,
    crc: u32,
}

impl Entry<'_> {
    fn unpack(&self) -> Option<Vec<u8>> {
        let bytes = if self.deflate {
            // One extra byte distinguishes an exact fit from a truncated expansion.
            let mut bytes = vec![0; self.size + 1];
            let mut decoder = Decompress::new(false);
            let status = decoder
                .decompress(self.packed, &mut bytes, FlushDecompress::Finish)
                .ok()?;
            if status != Status::StreamEnd
                || decoder.total_in() != self.packed.len() as u64
                || decoder.total_out() != self.size as u64
            {
                return None;
            }
            bytes.truncate(self.size);
            bytes
        } else {
            self.packed.to_vec()
        };
        let mut crc = Crc::new();
        crc.update(&bytes);
        (crc.sum() == self.crc).then_some(bytes)
    }
}

// Check both directories and the full layout before inflating any entry.
fn directory(bytes: &[u8]) -> Option<Vec<Entry<'_>>> {
    if bytes.len() > PACKED {
        return None;
    }
    let (body, end) = bytes.split_at_checked(bytes.len().checked_sub(22)?)?;
    let count = short(end, 10)?;
    let (payload, mut table) = body.split_at_checked(word(end, 16)? as usize)?;
    if word(end, 0)? != 0x06054b50
        || word(end, 4)? != 0
        || short(end, 20)? != 0
        || !(1..=200).contains(&count)
        || short(end, 8)? != count
        || word(end, 12)? as usize != table.len()
    {
        return None;
    }
    let mut names = BTreeSet::new();
    let mut remaining = 50 * MIB;
    let mut entries = Vec::new();
    for _ in 0..count {
        let (header, rest) = table.split_at_checked(46)?;
        let n = short(header, 28)? as usize;
        let (raw, rest) = rest.split_at_checked(n)?;
        table = rest;
        let name = std::str::from_utf8(raw).ok()?;
        let flags = short(header, 8)?;
        let method = short(header, 10)?;
        let packed = word(header, 20)? as usize;
        let size = word(header, 24)? as usize;
        let offset = word(header, 42)? as usize;
        let (local, data) = payload.get(offset..)?.split_at_checked(30)?;
        let (local_name, data) = data.split_at_checked(n)?;
        let data = data.get(..packed)?;
        if word(header, 0)? != 0x02014b50
            || !(1..=512).contains(&n)
            || !matches!(method, 0 | 8)
            || (method == 0 && size != packed)
            || flags & !(if method == 8 { 0x806 } else { 0x800 }) != 0
            || word(header, 30)? != 0
            || short(header, 34)? != 0
            || !matches!(short(header, 40)? & 0xf000, 0 | 0x8000)
            || short(header, 38)? & 0x10 != 0
            || word(local, 0)? != 0x04034b50
            || short(local, 28)? != 0
            || local[4..28] != header[6..30]
            || local_name != raw
            || !names.insert(name.to_ascii_lowercase())
            || size > limit(name)?
        {
            return None;
        }
        remaining = remaining.checked_sub(size)?;
        let entry = Entry {
            name,
            packed: data,
            size,
            deflate: method == 8,
            crc: word(header, 16)?,
        };
        entries.push((offset, entry));
    }
    entries.sort_unstable_by_key(|(offset, _)| *offset);
    let mut next = 0;
    for (offset, entry) in &entries {
        if *offset != next {
            return None;
        }
        next += 30 + entry.name.len() + entry.packed.len();
    }
    if !table.is_empty() || next != payload.len() {
        return None;
    }
    Some(entries.into_iter().map(|(_, entry)| entry).collect())
}

pub(super) fn read(bytes: &[u8]) -> Option<Archive> {
    let mut manifest = None;
    let mut signature = None;
    let mut hashes = BTreeMap::new();
    let mut worker = None;
    let mut wasm = None;
    for entry in directory(bytes)? {
        let file = entry.unpack()?;
        match entry.name {
            "manifest.json" => manifest = Some(file),
            "SIGNATURE" => signature = Some(file),
            "BUILD.json" => {} // Unsigned build information never supplies executable data.
            name => {
                hashes.insert(name.to_owned(), digest(&file));
                if name == "plugin.wasm" {
                    wasm = Some(Zeroizing::new(file));
                } else if name == "worker.js" {
                    worker = Some(Zeroizing::new(file));
                }
            }
        }
    }
    Some(Archive {
        manifest: manifest?,
        signature,
        hashes,
        worker: worker?,
        wasm,
    })
}
