//! What a device trusts about other accounts' keys: the key it first saw (trust on first use),
//! the key the person verified, the highest values the instance showed, and the devices the
//! person acknowledged or blocked. One record per account.

use serde::{Deserialize, Serialize};

use super::api::Directory;
use crate::codec;

/// Most acknowledged or blocked devices a record keeps.
pub const LIST_MAX: usize = 256;
const USERNAME_MAX: usize = 64;
const AEK_MAX: usize = 4096;
const DEVICE_MAX: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// A rotation the old key signed.
    NewKey,
    /// A key that replaced the old one.
    Replaced,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRecord {
    pub username: String,
    pub first_aek: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_aek: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<i64>,
    pub identity_seq: i64,
    pub account_at: i64,
    pub approved_only: bool,
    pub acked_devices: Vec<String>,
    pub blocked_devices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known_cause"
    )]
    pub cause: Option<Cause>,
}

fn known_cause<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Cause>, D::Error> {
    let text = Option::<String>::deserialize(d)?;
    Ok(match text.as_deref() {
        Some("new_key") => Some(Cause::NewKey),
        Some("replaced") => Some(Cause::Replaced),
        _ => None,
    })
}

const SAFE: i64 = (1 << 53) - 1;

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn safe(n: i64) -> bool {
    (-SAFE..=SAFE).contains(&n)
}

impl TrustRecord {
    /// Whether the record has the shape a stored record must have.
    pub fn fits(&self) -> bool {
        let list = |l: &[String]| l.len() <= LIST_MAX && l.iter().all(|d| units(d) <= DEVICE_MAX);
        (1..=USERNAME_MAX).contains(&units(&self.username))
            && units(&self.first_aek) <= AEK_MAX
            && self
                .verified_aek
                .as_deref()
                .is_none_or(|k| units(k) <= AEK_MAX)
            && [self.identity_seq, self.account_at].into_iter().all(safe)
            && [self.verified_at, self.changed_at]
                .into_iter()
                .flatten()
                .all(safe)
            && list(&self.acked_devices)
            && list(&self.blocked_devices)
    }

    /// A stored or received value as a record; `None` when it isn't one.
    pub fn read(value: &serde_json::Value) -> Option<TrustRecord> {
        serde_json::from_value::<TrustRecord>(value.clone())
            .ok()
            .filter(TrustRecord::fits)
    }
}

/// The values that read as records; others are left out.
pub fn records(values: &[serde_json::Value]) -> Vec<TrustRecord> {
    values.iter().filter_map(TrustRecord::read).collect()
}

fn added(mut list: Vec<String>, id: &str) -> Vec<String> {
    if list.iter().any(|d| d == id) {
        return list;
    }
    list.push(id.to_owned());
    let over = list.len().saturating_sub(LIST_MAX);
    list.drain(..over);
    list
}

/// What the instance shows of an account's key now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub aek: String,
    pub identity_seq: i64,
    pub account_at: i64,
    pub approved_only: bool,
    pub cause: Option<Cause>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observed {
    None,
    KeyChanged,
    RefusedLower,
}

/// Takes what the instance shows now. A lower identity sequence is refused and keeps the record;
/// a new key moves `first_aek` and notes when and why; an older account record keeps the newer.
pub fn observe(
    username: &str,
    r: Option<&TrustRecord>,
    seen: &Seen,
    now: i64,
) -> (TrustRecord, Observed) {
    let Some(r) = r else {
        return (
            TrustRecord {
                username: username.to_owned(),
                first_aek: seen.aek.clone(),
                verified_aek: None,
                verified_at: None,
                identity_seq: seen.identity_seq,
                account_at: seen.account_at,
                approved_only: seen.approved_only,
                acked_devices: Vec::new(),
                blocked_devices: Vec::new(),
                changed_at: None,
                cause: None,
            },
            Observed::None,
        );
    };
    if seen.identity_seq < r.identity_seq {
        return (r.clone(), Observed::RefusedLower);
    }
    let (account_at, approved_only) = match seen.account_at >= r.account_at {
        true => (seen.account_at, seen.approved_only),
        false => (r.account_at, r.approved_only),
    };
    let mut next = TrustRecord {
        account_at,
        approved_only,
        identity_seq: seen.identity_seq,
        ..r.clone()
    };
    if seen.aek == r.first_aek {
        return (next, Observed::None);
    }
    next.first_aek = seen.aek.clone();
    next.changed_at = Some(now);
    next.cause = seen.cause;
    (next, Observed::KeyChanged)
}

/// A record restored from a backup or another device, merged into this one. The higher identity
/// sequence and the newer account record win, a restored value never replaces a newer local one,
/// and acknowledged and blocked devices add up.
pub fn merge(local: &TrustRecord, restored: &TrustRecord) -> TrustRecord {
    let mut out = local.clone();
    if restored.identity_seq > local.identity_seq {
        out.first_aek = restored.first_aek.clone();
        out.identity_seq = restored.identity_seq;
        if restored.changed_at.is_some() {
            out.changed_at = restored.changed_at;
        }
        if restored.cause.is_some() {
            out.cause = restored.cause;
        }
    }
    if restored.account_at > local.account_at {
        out.account_at = restored.account_at;
        out.approved_only = restored.approved_only;
    }
    if let Some(aek) = &restored.verified_aek
        && restored.verified_at.unwrap_or(0) > local.verified_at.unwrap_or(-1)
    {
        out.verified_aek = Some(aek.clone());
        out.verified_at = Some(restored.verified_at.unwrap_or(0));
    }
    out.acked_devices = restored
        .acked_devices
        .iter()
        .fold(local.acked_devices.clone(), |l, d| added(l, d));
    out.blocked_devices = restored
        .blocked_devices
        .iter()
        .fold(local.blocked_devices.clone(), |l, d| added(l, d));
    out
}

/// Merges restored records into the local ones they name; records for new accounts are taken
/// as they are.
pub fn merge_all(local: &[TrustRecord], restored: &[TrustRecord]) -> Vec<TrustRecord> {
    restored
        .iter()
        .map(|r| match local.iter().find(|l| l.username == r.username) {
            Some(have) => merge(have, r),
            None => r.clone(),
        })
        .collect()
}

pub fn verify(r: &TrustRecord, aek: &str, now: i64) -> TrustRecord {
    TrustRecord {
        verified_aek: Some(aek.to_owned()),
        verified_at: Some(now),
        ..r.clone()
    }
}

pub fn ack(r: &TrustRecord, device: &str) -> TrustRecord {
    TrustRecord {
        acked_devices: added(r.acked_devices.clone(), device),
        ..r.clone()
    }
}

pub fn block(r: &TrustRecord, device: &str, on: bool) -> TrustRecord {
    let blocked_devices = match on {
        true => added(r.blocked_devices.clone(), device),
        false => r
            .blocked_devices
            .iter()
            .filter(|d| *d != device)
            .cloned()
            .collect(),
    };
    TrustRecord {
        blocked_devices,
        ..r.clone()
    }
}

fn verifies(sig: Option<&str>, msg: &[u8], key: &[u8]) -> bool {
    sig.and_then(codec::unb64u)
        .is_some_and(|s| crate::profile::verify(key, msg, &s))
}

/// What the directory shows of `username`'s key; `None` for an account without one.
pub fn seen_of(username: &str, dir: &Directory) -> Option<Seen> {
    let text = dir.identity_pub.as_deref()?;
    let aek = codec::unb64u(text)?;
    let seq = dir.identity_seq?;
    crate::profile::key_of(&aek).ok()?;
    let rec = dir.account.as_ref();
    let approved_only = rec.is_some_and(|r| {
        r.approved_only
            && codec::account_bytes(username, true, r.at)
                .is_ok_and(|msg| verifies(Some(&r.sig), &msg, &aek))
    });
    let last = dir.rotations.iter().find(|r| r.seq == seq);
    let cause = last.map(|l| {
        let old = l.old_pub.as_deref().and_then(codec::unb64u);
        let signed = old.is_some_and(|old| {
            codec::rotate_bytes(username, &old, &aek, l.seq)
                .is_ok_and(|msg| verifies(l.sig.as_deref(), &msg, &old))
        });
        match signed {
            true => Cause::NewKey,
            false => Cause::Replaced,
        }
    });
    Some(Seen {
        aek: text.to_owned(),
        identity_seq: i64::from(seq),
        account_at: rec.map_or(0, |r| r.at as i64),
        approved_only,
        cause,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn seen(aek: &str, seq: i64) -> Seen {
        Seen {
            aek: aek.into(),
            identity_seq: seq,
            account_at: 0,
            approved_only: false,
            cause: None,
        }
    }

    #[test]
    fn a_new_key_moves_the_first_key_and_a_lower_sequence_is_refused() {
        let (r0, e0) = observe("bob", None, &seen("K1", 1), 10);
        assert_eq!((r0.first_aek.as_str(), e0), ("K1", Observed::None));
        let r1 = verify(&r0, "K1", 20);
        let (r2, e2) = observe(
            "bob",
            Some(&r1),
            &Seen {
                cause: Some(Cause::NewKey),
                ..seen("K2", 2)
            },
            30,
        );
        assert_eq!(e2, Observed::KeyChanged);
        assert_eq!(r2.first_aek, "K2");
        assert_eq!(r2.changed_at, Some(30));
        assert_eq!(r2.cause, Some(Cause::NewKey));
        assert_eq!(r2.verified_aek.as_deref(), Some("K1"));
        let (r3, e3) = observe("bob", Some(&r2), &seen("K1", 1), 40);
        assert_eq!((r3, e3), (r2, Observed::RefusedLower));
    }

    #[test]
    fn merging_keeps_the_newer_values_and_adds_up_devices() {
        let local = TrustRecord {
            acked_devices: vec!["a".into()],
            verified_aek: Some("K1".into()),
            verified_at: Some(50),
            ..observe("bob", None, &seen("K1", 1), 10).0
        };
        let restored = TrustRecord {
            acked_devices: vec!["b".into(), "a".into()],
            blocked_devices: vec!["c".into()],
            verified_aek: Some("K0".into()),
            verified_at: Some(40),
            changed_at: Some(5),
            ..observe("bob", None, &seen("K2", 2), 10).0
        };
        let m = merge(&local, &restored);
        assert_eq!(m.first_aek, "K2");
        assert_eq!(m.identity_seq, 2);
        assert_eq!(m.changed_at, Some(5));
        assert_eq!(m.verified_aek.as_deref(), Some("K1"));
        assert_eq!(m.acked_devices, ["a", "b"]);
        assert_eq!(m.blocked_devices, ["c"]);
    }

    fn seen_at(aek: &str, seq: i64, account_at: i64, approved_only: bool) -> Seen {
        Seen {
            account_at,
            approved_only,
            ..seen(aek, seq)
        }
    }

    #[test]
    fn an_older_account_record_keeps_the_newer_one() {
        let r0 = observe("bob", None, &seen_at("K1", 1, 50, true), 0).0;
        let r1 = observe("bob", Some(&r0), &seen_at("K1", 1, 40, false), 1).0;
        assert_eq!((r1.approved_only, r1.account_at), (true, 50));
        let r2 = observe("bob", Some(&r1), &seen_at("K1", 1, 60, false), 2).0;
        assert_eq!((r2.approved_only, r2.account_at), (false, 60));
    }

    #[test]
    fn acknowledged_and_blocked_devices() {
        let r0 = observe("bob", None, &seen("K1", 1), 0).0;
        let r1 = block(&ack(&ack(&r0, "d1"), "d1"), "d2", true);
        assert_eq!(r1.acked_devices, ["d1"]);
        assert_eq!(r1.blocked_devices, ["d2"]);
        assert!(block(&r1, "d2", false).blocked_devices.is_empty());
    }

    #[test]
    fn a_restored_record_never_wins_over_a_newer_local_one() {
        let base = observe("bob", None, &seen_at("K2", 2, 10, false), 0).0;
        let local = verify(&ack(&base, "d1"), "K2", 100);
        let older = TrustRecord {
            verified_aek: Some("K1".into()),
            verified_at: Some(50),
            blocked_devices: vec!["d9".into()],
            ..observe("bob", None, &seen_at("K1", 1, 5, false), 0).0
        };
        let m = merge(&local, &older);
        assert_eq!(m.first_aek, "K2");
        assert_eq!(m.verified_aek.as_deref(), Some("K2"));
        assert_eq!(m.account_at, 10);
        assert_eq!(m.acked_devices, ["d1"]);
        assert_eq!(m.blocked_devices, ["d9"]);
        let newer = observe("bob", None, &seen_at("K3", 3, 20, false), 0).0;
        let n = merge(&local, &newer);
        assert_eq!(n.first_aek, "K3");
        assert_eq!(n.verified_aek.as_deref(), Some("K2"));
    }

    fn dir_of(username: &str, seeds: &[u8], approved_only: Option<bool>) -> Directory {
        let keys: Vec<crate::profile::SignatureKeys> = seeds
            .iter()
            .map(|n| crate::profile::SignatureKeys::from_seed(&[*n; 32]))
            .collect();
        let seq = keys.len() as u32;
        let last = &keys[keys.len() - 1];
        let account = approved_only.map(|on| super::super::api::AccountRecord {
            approved_only: on,
            at: 77,
            sig: codec::b64u(&last.sign_bytes(&codec::account_bytes(username, on, 77).unwrap())),
        });
        let rotations = match keys.len() {
            1 => vec![],
            n => {
                let old = &keys[n - 2];
                let msg = codec::rotate_bytes(username, old.public(), last.public(), seq).unwrap();
                vec![super::super::api::RotationRecord {
                    seq,
                    old_pub: Some(codec::b64u(old.public())),
                    new_pub: codec::b64u(last.public()),
                    sig: Some(codec::b64u(&old.sign_bytes(&msg))),
                    device_id: None,
                    at: 5,
                }]
            }
        };
        Directory {
            identity_pub: Some(codec::b64u(last.public())),
            identity_seq: Some(seq),
            account,
            devices: vec![],
            rotations,
        }
    }

    #[test]
    fn the_directory_gives_the_key_a_signed_account_record_and_the_cause_of_a_change() {
        let first = seen_of("bob", &dir_of("bob", &[1], Some(true))).expect("a key");
        assert!(first.approved_only);
        assert_eq!(first.cause, None);
        let rotated = seen_of("bob", &dir_of("bob", &[1, 2], None)).expect("a key");
        assert_eq!(rotated.cause, Some(Cause::NewKey));
        let mut forged = dir_of("bob", &[1, 2], None);
        forged.rotations[0].sig = None;
        assert_eq!(
            seen_of("bob", &forged).unwrap().cause,
            Some(Cause::Replaced)
        );
        let mut unsigned = dir_of("bob", &[1], Some(true));
        if let Some(a) = &mut unsigned.account {
            a.sig = codec::b64u(&[0; 64]);
        }
        assert!(!seen_of("bob", &unsigned).unwrap().approved_only);
        let none = Directory {
            identity_pub: None,
            ..dir_of("bob", &[1], None)
        };
        assert_eq!(seen_of("bob", &none), None);
    }

    #[test]
    fn records_read_only_their_shape_and_keep_long_keys() {
        let key = "k".repeat(2700);
        let good = json!({
            "username": "bob", "first_aek": key, "identity_seq": 1, "account_at": 0,
            "approved_only": false, "acked_devices": [], "blocked_devices": [],
            "cause": "something newer", "extra": 1
        });
        let read = TrustRecord::read(&good).expect("reads");
        assert_eq!(read.cause, None);
        assert_eq!(read.first_aek.len(), 2700);
        let mut bad = good.clone();
        bad["username"] = json!("");
        assert_eq!(TrustRecord::read(&bad), None);
        let mut many = good.clone();
        many["acked_devices"] = json!(vec!["d"; LIST_MAX + 1]);
        assert_eq!(TrustRecord::read(&many), None);
        let full = (0..LIST_MAX + 3).fold(Vec::new(), |l, i| added(l, &i.to_string()));
        assert_eq!(full.len(), LIST_MAX);
        assert_eq!(full[0], "3");
    }
}
