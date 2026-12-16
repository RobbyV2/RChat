//! `assets/seal_vectors.json`: the sealed records the instance and the browser both read.

use rchat_crypto::Error;
use rchat_crypto::record::{self, Header, Version};
use serde::Deserialize;

const VECTORS: &str = include_str!("../../../assets/seal_vectors.json");

#[derive(Deserialize)]
struct Vectors {
    v: u32,
    aad: Vec<AadCase>,
    records: Vec<RecordCase>,
    malformed: Vec<String>,
}

#[derive(Deserialize)]
struct AadCase {
    kind: String,
    parts: Vec<String>,
    hex: String,
}

#[derive(Deserialize)]
struct RecordCase {
    name: String,
    version: u8,
    key_id: u32,
    key: String,
    nonce: String,
    aad: String,
    plain: String,
    record: String,
}

fn vectors() -> Vectors {
    serde_json::from_str(VECTORS).expect("vectors")
}

fn unhex(text: &str) -> Vec<u8> {
    hex::decode(text).expect("hex")
}

#[test]
fn associated_data_is_built_as_the_vectors_name_it() {
    let Vectors { v, aad, .. } = vectors();
    assert_eq!(v, 1);
    assert!(!aad.is_empty());
    for AadCase { kind, parts, hex } in aad {
        let [a, b, c, d] = [0, 1, 2, 3].map(|i| parts.get(i).map(String::as_str).unwrap_or(""));
        let built = match kind.as_str() {
            "row" => record::row_aad(a, b, c, d.parse().expect("key id")),
            "dek" => record::dek_aad(a, b.parse().expect("generation"), c),
            "dev" => record::device_aad(a, b, c),
            other => panic!("unknown kind {other}"),
        };
        assert_eq!(hex::encode(built), hex, "{kind} {parts:?}");
    }
}

#[test]
fn every_record_opens_and_seals_to_the_same_bytes() {
    let Vectors { records, .. } = vectors();
    assert!(records.iter().any(|r| r.version == 1));
    assert!(records.iter().any(|r| r.version == 2));
    for RecordCase {
        name,
        version,
        key_id,
        key,
        nonce,
        aad,
        plain,
        record: sealed,
    } in records
    {
        let version = Version::from_id(version).expect("version");
        let key: [u8; 32] = unhex(&key).try_into().expect("key");
        let (nonce, aad, plain, sealed) =
            (unhex(&nonce), unhex(&aad), unhex(&plain), unhex(&sealed));
        let head = Header { version, key_id };
        assert_eq!(record::header(&sealed), Ok(head), "{name}");
        let parts = record::parts(&sealed).expect("parts");
        assert_eq!(parts.nonce, nonce, "{name}");
        assert_eq!(
            record::open(version, &key, &aad, &sealed),
            Ok(plain.clone()),
            "{name}"
        );
        assert_eq!(
            record::seal(head, &key, &nonce, &aad, &plain),
            Ok(sealed.clone()),
            "{name}"
        );
        assert_eq!(
            record::frame(head, parts.nonce, parts.sealed),
            Ok(sealed.clone()),
            "{name}"
        );
        let other = match version {
            Version::Server => Version::Device,
            Version::Device => Version::Server,
        };
        assert_eq!(
            record::open(other, &key, &aad, &sealed),
            Err(Error::Malformed),
            "{name}"
        );
    }
}

#[test]
fn malformed_bytes_are_no_record() {
    let Vectors { malformed, .. } = vectors();
    assert!(!malformed.is_empty());
    for bad in malformed {
        assert_eq!(record::header(&unhex(&bad)), Err(Error::Malformed), "{bad}");
    }
}
