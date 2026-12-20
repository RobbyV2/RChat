//! The encrypted account section carried by a config string or file.
//! Pairing sends the compressed dump over the pair's own sealed channel.
use super::{Header, account, dump};
use crate::proto::{
    bytes::{b64u, bytes_of, from_b64u},
    canonical::{canonical_bytes, int_at_least, is_int},
    limits::Local,
    rng::Rng,
};
use rchat_crypto::{
    aead::{self, Aead},
    kdf,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;

const TAG: &[u8] = b"rchat-p2p-transfer1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Damaged,
    Newer,
    Weak,
    Heavy,
    WrongPassphrase,
}

#[derive(Clone, Copy)]
pub struct Cost {
    m: u32,
    t: u32,
    p: u32,
}

impl Cost {
    fn from_limits(limits: &Local, prefix: &str) -> Self {
        let get = |name| limits.whole(&format!("transfer.kdf{prefix}{name}")) as u32;
        Self {
            m: get('M'),
            t: get('T'),
            p: get('P'),
        }
    }

    pub fn device(limits: &Local, mobile: bool) -> Self {
        Self::from_limits(limits, if mobile { "Mobile" } else { "Desktop" })
    }

    pub fn parse(k: &Value) -> Option<Self> {
        if k.as_object()?.len() != 4 || k["alg"] != "argon2id" {
            return None;
        }
        let param = |name: &str| u32::try_from(int_at_least(&k[name], 1)?).ok();
        Some(Self {
            m: param("m")?,
            t: param("t")?,
            p: param("p")?,
        })
    }

    fn wire(self) -> Value {
        json!({"alg":"argon2id","m":self.m,"t":self.t,"p":self.p})
    }

    pub fn aad(self, salt: &str) -> Option<Vec<u8>> {
        bytes_of::<16>(salt)?;
        let mut bytes = TAG.to_owned();
        bytes.extend(canonical_bytes(
            &json!({"v":1, "kdf":self.wire(), "salt":salt}),
        )?);
        Some(bytes)
    }
}

pub struct Policy {
    min: Cost,
    max: Cost,
    dump_max: usize,
}

impl Policy {
    pub fn new(limits: &Local) -> Self {
        Self {
            min: Cost::from_limits(limits, "Min"),
            max: Cost::from_limits(limits, "Max"),
            dump_max: usize::try_from(limits.whole("transfer.dumpMax")).unwrap_or(usize::MAX),
        }
    }

    fn derive(&self, pass: &str, salt: &[u8; 16], cost: Cost) -> Result<Key, Error> {
        let Cost { m, t, p } = cost;
        if m < self.min.m || t < self.min.t || p < self.min.p {
            return Err(Error::Weak);
        }
        if m > self.max.m || t > self.max.t || p > self.max.p {
            return Err(Error::Heavy);
        }
        let mut password = pass.nfc().collect::<String>().into_bytes();
        let bytes = kdf::argon2id(&password, salt, m, t, p, 32);
        password.fill(0);
        bytes.map(Key).map_err(|_| Error::Heavy)
    }

    /// The native host checks cost before deriving a key and binds the
    /// optional attachments to this dump before exposing any rows.
    pub fn open(
        &self,
        section: &Value,
        pass: &str,
        files: Option<&Header>,
    ) -> Result<Opened, Error> {
        if !is_int(&section["v"], 1) || section.as_object().is_none_or(|x| x.len() != 5) {
            return Err(Error::Damaged);
        }
        let cost = Cost::parse(&section["kdf"]).ok_or(Error::Damaged)?;
        let salt = section["salt"].as_str().ok_or(Error::Damaged)?;
        let iv = section["iv"]
            .as_str()
            .and_then(bytes_of::<12>)
            .ok_or(Error::Damaged)?;
        let ct = section["ct"]
            .as_str()
            .and_then(from_b64u)
            .ok_or(Error::Damaged)?;
        let key = self.derive(pass, &bytes_of(salt).ok_or(Error::Damaged)?, cost)?;
        let aad = cost.aad(salt).ok_or(Error::Damaged)?;
        let raw = aead::open(Aead::Aes256Gcm, key.raw(), &iv, &aad, &ct)
            .map_err(|_| Error::WrongPassphrase)?;
        let mut rows = Vec::new();
        let head = dump::read(&raw, self.dump_max, |name, value, index| {
            if account::transferable(name) {
                rows.push((name.to_owned(), value.clone(), index.cloned()));
            }
            Ok(())
        })
        .map_err(|e| match e {
            dump::Error::Newer => Error::Newer,
            dump::Error::Damaged => Error::Damaged,
        })?;
        let mut identities = rows.iter().filter(|(name, _, _)| name == "self");
        let identity = identities.next().ok_or(Error::Damaged)?;
        if identities.next().is_some() || !account::tagged_valid(&identity.1) {
            return Err(Error::Damaged);
        }
        let files_key = if let Some(files) = files {
            if files.id != head.id {
                return Err(Error::Damaged);
            }
            Some(files.files_key(key.raw()).ok_or(Error::Damaged)?)
        } else {
            None
        };
        Ok(Opened {
            head,
            rows,
            files_key,
        })
    }

    pub fn seal(
        &self,
        rng: &impl Rng,
        pass: &str,
        cost: Cost,
        dump: &Opened,
        files: bool,
    ) -> Result<Sealed, Error> {
        let head = dump::Header::new(&b64u(&rng.bytes::<16>()), dump.head.at)
            .map_err(|_| Error::Damaged)?;
        let raw = dump.portable(&head)?;
        let salt = rng.bytes::<16>();
        let iv = rng.bytes::<12>();
        let key = self.derive(pass, &salt, cost)?;
        let section = key.seal(&raw, cost, &salt, &iv)?;
        let attachments = if files {
            let header = Header::new(&head.id, &b64u(&rng.bytes::<16>())).ok_or(Error::Damaged)?;
            let files_key = header.files_key(key.raw()).ok_or(Error::Damaged)?;
            Some((header, files_key))
        } else {
            None
        };
        Ok(Sealed {
            section,
            attachments,
        })
    }
}

struct Key(Vec<u8>);

impl Drop for Key {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

impl Key {
    fn raw(&self) -> &[u8; 32] {
        self.0.as_slice().try_into().expect("derived a 32-byte key")
    }
    fn seal(&self, raw: &[u8], cost: Cost, salt: &[u8; 16], iv: &[u8; 12]) -> Result<Value, Error> {
        let salt = b64u(salt);
        let aad = cost.aad(&salt).ok_or(Error::Damaged)?;
        let ct =
            aead::seal(Aead::Aes256Gcm, self.raw(), iv, &aad, raw).map_err(|_| Error::Damaged)?;
        Ok(json!({"v":1,"kdf":cost.wire(),"salt":salt,"iv":b64u(iv),"ct":b64u(&ct)}))
    }
}

pub struct Opened {
    pub head: dump::Header,
    pub rows: Vec<(String, Value, Option<Value>)>,
    pub files_key: Option<[u8; 32]>,
}

fn may_copy(event: &Value, events: &HashMap<&str, &Value>) -> bool {
    let mut row = event;
    let mut relation = "event";
    loop {
        relation = crate::history::copy_step(
            relation,
            row["room"] == event["room"],
            row.get("disappearAt").is_some(),
            row["expired"] == true,
            row["type"] == "fedit",
            row["target"].as_str().is_some_and(|id| !id.is_empty()),
            row["thread"].as_str().is_some_and(|id| !id.is_empty()),
        );
        match relation {
            "keep" => return true,
            "omit" => return false,
            key => {
                let Some(next) = row[key].as_str().and_then(|id| events.get(id)) else {
                    return false;
                };
                row = next;
            }
        }
    }
}

impl Opened {
    /// Preserve the signed chain, never a durable copy of a disappearing
    /// body or its pending send. Index first because edits can precede posts.
    pub fn portable(&self, head: &dump::Header) -> Result<Vec<u8>, Error> {
        let mut events = HashMap::new();
        let mut omitted = HashMap::new();
        for (table, row, _) in &self.rows {
            if table != "events" {
                continue;
            }
            let id = row["id"].as_str().ok_or(Error::Damaged)?;
            if events.contains_key(id) || omitted.contains_key(id) {
                return Err(Error::Damaged);
            }
            if row["unreadable"] == true {
                omitted.insert(id, None);
            } else {
                events.insert(id, row);
            }
        }
        for (&id, &row) in &events {
            if row["layer"] != "c" || may_copy(row, &events) {
                continue;
            }
            let mut header = row.clone();
            let fields = header.as_object_mut().ok_or(Error::Damaged)?;
            fields.remove("files");
            fields.remove("atts");
            header["wire"] = json!({"ev": row["wire"]["ev"],"c":null,"sig":row["wire"]["sig"]});
            header["redacted"] = Value::Bool(true);
            header["purged"] = Value::Bool(true);
            header["expired"] = Value::Bool(true);
            omitted.insert(id, Some(header));
        }
        Ok(dump::write(
            head,
            self.rows.iter().filter_map(|(name, row, key)| {
                let value = match name.as_str() {
                    "events" => match omitted.get(row["id"].as_str()?) {
                        Some(header) => header.as_ref()?,
                        None => row,
                    },
                    "outbox" => {
                        let id = row["id"].as_str()?;
                        if !events.contains_key(id) || omitted.contains_key(id) {
                            return None;
                        }
                        row
                    }
                    _ if account::transferable(name) => row,
                    _ => return None,
                };
                Some((name.as_str(), value, key.as_ref()))
            }),
        ))
    }
}

pub struct Sealed {
    pub section: Value,
    pub attachments: Option<(Header, [u8; 32])>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{limits::registry, rng::FixedRng};

    #[test]
    fn a_move_drops_timed_bodies_dependents_and_pending_sends() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../../../assets/p2p/move.json")).unwrap();
        let sec = &fixture["section"];
        let pass = fixture["pass"].as_str().unwrap();
        let cost = Cost::parse(&sec["kdf"]).unwrap();
        let mut policy = Policy::new(&registry().local([]));
        policy.min = cost;
        let mut source = policy.open(sec, pass, None).unwrap();
        source.rows.retain(|(name, ..)| name == "self");
        source
            .rows
            .push(("outbox".into(), json!({"id":"gone"}), None));
        for (id, extra) in [
            ("edit", json!({"target":"reply"})),
            ("reply", json!({"thread":"root"})),
            ("root", json!({"disappearAt": 9000000000000_i64})),
            ("missing", json!({"target":"gone"})),
            ("unreadable", json!({"unreadable":true})),
            ("kept", json!({})),
        ] {
            let mut event = json!({"id":id,"room":"r","layer":"c","files":["index"],"atts":["h"],
                "wire":{"ev":{"id":id},"sig":"signature","c":{"body":"content"}}});
            event
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            source.rows.push(("events".into(), event, None));
            source.rows.push(("outbox".into(), json!({"id":id}), None));
        }
        let export = policy
            .seal(&FixedRng::new("copy"), pass, cost, &source, false)
            .unwrap();
        let restored = policy.open(&export.section, pass, None).unwrap();
        let mut headers = 0;
        let mut pending = Vec::new();
        for (name, row, _) in restored.rows {
            match name.as_str() {
                "outbox" => pending.push(row["id"].clone()),
                "events" if row["id"] == "kept" => assert!(row["wire"]["c"].is_object()),
                "events" => {
                    assert_ne!(row["id"], "unreadable");
                    assert!(row["wire"]["c"].is_null());
                    assert_eq!(row["wire"]["sig"], "signature");
                    assert_eq!(row["expired"], true);
                    assert_eq!(row["purged"], true);
                    assert!(row.get("files").is_none() && row.get("atts").is_none());
                    headers += 1;
                }
                _ => {}
            }
        }
        assert_eq!(headers, 4);
        assert_eq!(pending, [json!("kept")]);
    }

    #[test]
    fn browser_section_is_reproduced_and_native_sections_reopen() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../../../assets/p2p/move.json")).unwrap();
        let sec = &fixture["section"];
        let pass = fixture["pass"].as_str().unwrap();
        let cost = Cost::parse(&sec["kdf"]).unwrap();
        let mut policy = Policy::new(&registry().local([]));
        assert_eq!(policy.open(sec, pass, None).err(), Some(Error::Weak));
        // The recorded fixture uses a deliberately small cost for test runs.
        policy.min = cost;
        let mut heavy = sec.clone();
        heavy["kdf"]["m"] = json!(policy.max.m + 1);
        assert_eq!(policy.open(&heavy, pass, None).err(), Some(Error::Heavy));
        assert_eq!(
            policy.open(sec, "wrong", None).err(),
            Some(Error::WrongPassphrase)
        );
        let salt = bytes_of(sec["salt"].as_str().unwrap()).unwrap();
        let iv = bytes_of(sec["iv"].as_str().unwrap()).unwrap();
        let key = policy.derive(pass, &salt, cost).unwrap();
        let deflated = from_b64u(fixture["deflated"].as_str().unwrap()).unwrap();
        assert_eq!(key.seal(&deflated, cost, &salt, &iv).unwrap(), *sec);
        let original = policy.open(sec, pass, None).unwrap();
        let own = policy
            .seal(&FixedRng::new("move"), "café", cost, &original, true)
            .unwrap();
        let (files, expected) = own.attachments.unwrap();
        let restored = policy
            .open(&own.section, "cafe\u{301}", Some(&files))
            .unwrap();
        assert_ne!(restored.head.id, original.head.id);
        assert_eq!(restored.head.id, files.id);
        assert!(restored.rows == original.rows);
        assert!(restored.files_key == Some(expected));
        let wrong = Header::new("another-portable-id", &files.salt).unwrap();
        assert_eq!(
            policy.open(&own.section, "café", Some(&wrong)).err(),
            Some(Error::Damaged)
        );
    }
}
