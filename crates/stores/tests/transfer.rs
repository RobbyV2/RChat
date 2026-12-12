use std::cell::Cell;
use std::io::{self, Write};

use rchat_placement::*;
use rchat_stores::{ArchiveTime, Error, Material, Stage, StoredRef, open, padme, put};

struct Memory<'a>(&'a Cell<bool>, Vec<u8>);

impl Write for Memory<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        assert!(buf.len() <= rchat_crypto::file::SEALED_CHUNK);
        self.1.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stage for Memory<'_> {
    type Receipt = Vec<u8>;
    fn commit(self, _: &StoredRef) -> Result<Vec<u8>, Error> {
        self.0.set(true);
        Ok(self.1)
    }
}

fn place(size: u64, store: Store, class: Class, p2p: bool) -> Placement {
    let mut site = shipped_site(1 << 30);
    if class == Class::HistoryArchive {
        site.rows
            .iter_mut()
            .find(|(c, _)| *c == class)
            .unwrap()
            .1
            .clear_when_public = true;
    }
    decide(&Ask {
        site: Some(&site),
        place: None,
        class,
        level: Level::Plain,
        size,
        public_place: true,
        own_node: true,
        this_upload: Some(store),
        saved: None,
        p2p,
        uploader: Uploader::Account,
    })
    .unwrap()
}

#[test]
fn lengths_are_padded_without_overflow() {
    assert_eq!(padme(0), Some(0));
    assert_eq!(padme(1), Some(1));
    assert_eq!(padme(129), Some(144));
    assert_eq!(padme(1 << 20), Some(1 << 20));
    assert_eq!(padme(u64::MAX), None);
}

#[test]
fn sealed_objects_round_trip_and_require_the_matching_right() {
    for size in [0, 1, 65535, 65536, 65537, 150000] {
        let data = vec![5; size];
        let done = Cell::new(false);
        let memory = || Memory(&done, vec![]);
        for p2p in [true, false] {
            let placement = place(size as u64, Store::Ipfs, Class::Attachment, p2p);
            let (object, key, raw) = put(&placement, None, &mut data.as_slice(), memory()).unwrap();
            assert!(done.replace(false));
            assert_eq!(object.stored_bytes(), raw.len() as u64);
            assert_eq!(object.key_ref().is_some(), !p2p);
            assert_eq!(matches!(key.material(), Material::Envelope(_)), p2p);
            assert_ne!(data, raw);
            let out = open(
                object.read_right(&key).unwrap(),
                &mut raw.as_slice(),
                memory(),
            )
            .unwrap();
            assert_eq!(out, data);
            assert!(done.replace(false));
            let (_, other, another) =
                put(&placement, None, &mut data.as_slice(), memory()).unwrap();
            assert_ne!(raw, another);
            assert!(object.read_right(&other).is_err());
            done.set(false);
            for index in [0, 32, raw.len() - 1] {
                let mut tampered = raw.clone();
                tampered[index] ^= 1;
                let result = open(
                    object.read_right(&key).unwrap(),
                    &mut tampered.as_slice(),
                    memory(),
                );
                assert_eq!(result.err(), Some(Error::Integrity));
                assert!(!done.get());
            }
        }
    }
}

#[test]
fn bad_lengths_and_clear_digest_mismatches_never_commit() {
    let done = Cell::new(false);
    let memory = || Memory(&done, vec![]);
    for store in [Store::Instance, Store::Ipfs] {
        let p = place(2, store, Class::Attachment, false);
        assert_eq!(
            put(&p, None, &mut &[1][..], memory()).err(),
            Some(Error::Short)
        );
        assert_eq!(
            put(&p, None, &mut &[1, 2, 3][..], memory()).err(),
            Some(Error::Excess)
        );
        assert!(!done.get());
    }
    let p = place(2, Store::Instance, Class::Attachment, false);
    let (object, key, _) = put(&p, None, &mut &[1, 2][..], memory()).unwrap();
    done.set(false);
    let read = object.read_right(&key).unwrap();
    assert_eq!(
        open(read, &mut &[2, 1][..], memory()).err(),
        Some(Error::Integrity)
    );
    assert!(!done.get());
}

#[test]
fn clear_history_needs_the_publication_delay_at_the_writer() {
    let p = place(2, Store::Ipfs, Class::HistoryArchive, false);
    let done = Cell::new(false);
    let memory = || Memory(&done, vec![]);
    assert_eq!(
        put(&p, None, &mut &[1, 2][..], memory()).err(),
        Some(Error::Delay)
    );
    assert!(!done.get());
    let time = ArchiveTime {
        closed_at: 0,
        now: 30 * 86400,
        delay_days: 30,
    };
    assert!(put(&p, Some(time), &mut &[1, 2][..], memory()).is_ok());
}
