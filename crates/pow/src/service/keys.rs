use std::collections::BTreeMap;

use serde::Serialize;
use serde::de::DeserializeOwned;
use zeroize::Zeroizing;

use super::{DAY, Error};

const DELAY: u64 = 120;
const MAX_ID: u32 = 99_999_999;
const MAX_KEYS: usize = 128;

pub(super) struct Key {
    id: String,
    bytes: Zeroizing<[u8; 32]>,
    created: u64,
}

impl Key {
    fn generate(id: u32, created: u64) -> Result<Self, Error> {
        let mut bytes = Zeroizing::new([0; 32]);
        getrandom::fill(&mut bytes[..]).map_err(|_| Error::Unavailable)?;
        Ok(Self {
            id: id.to_string(),
            bytes,
            created,
        })
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes[..]
    }

    pub(super) fn seal(&self, kind: &str, fields: &impl Serialize) -> Result<String, Error> {
        let payload = serde_json::to_vec(fields).map_err(|_| Error::Unavailable)?;
        let sealed = crate::seal(self.bytes(), kind, &self.id, &payload);
        (sealed.len() <= crate::SEALED_MAX)
            .then_some(sealed)
            .ok_or(Error::Unavailable)
    }
}

/// A validated snapshot of the instance's trust_key_<n> rows.
pub struct Keys {
    rows: BTreeMap<u32, Key>,
}

impl Keys {
    pub fn first(now: u64) -> Result<Self, Error> {
        let created = now.checked_sub(DELAY).ok_or(Error::Unavailable)?;
        Ok(Self {
            rows: BTreeMap::from([(1, Key::generate(1, created)?)]),
        })
    }

    pub fn from_rows<'a>(
        input: impl IntoIterator<Item = (&'a str, &'a str)>,
        now: u64,
    ) -> Result<Self, Error> {
        let mut rows = BTreeMap::new();
        for (name, value) in input {
            if rows.len() >= MAX_KEYS || name.len() > 18 || value.len() > 85 {
                return Err(Error::Settings);
            }
            let id = name.strip_prefix("trust_key_").ok_or(Error::Settings)?;
            let n = id.parse::<u32>().map_err(|_| Error::Settings)?;
            let (raw, created) = value.split_once(':').ok_or(Error::Settings)?;
            if !(1..=MAX_ID).contains(&n)
                || id != n.to_string()
                || rows.contains_key(&n)
                || raw.len() != 64
                || !raw.bytes().all(|v| v.is_ascii_hexdigit())
                || !created.bytes().all(|v| v.is_ascii_digit())
            {
                return Err(Error::Settings);
            }
            let mut bytes = Zeroizing::new([0; 32]);
            for (i, byte) in bytes.iter_mut().enumerate() {
                *byte =
                    u8::from_str_radix(&raw[2 * i..2 * i + 2], 16).map_err(|_| Error::Settings)?;
            }
            let created = created.parse().map_err(|_| Error::Settings)?;
            rows.insert(
                n,
                Key {
                    id: id.to_owned(),
                    created,
                    bytes,
                },
            );
        }
        let keys = Self { rows };
        keys.sealing(now).ok_or(Error::Settings)?;
        Ok(keys)
    }

    /// Serialize only for the protected settings transaction. Admin views use metadata().
    pub fn storage_rows(&self) -> impl Iterator<Item = (String, Zeroizing<String>)> + '_ {
        use std::fmt::Write;
        self.rows.values().map(|key| {
            let mut value = Zeroizing::new(String::with_capacity(85));
            for byte in key.bytes() {
                write!(value, "{byte:02x}").expect("writing to a string");
            }
            write!(value, ":{}", key.created).expect("writing to a string");
            (format!("trust_key_{}", key.id), value)
        })
    }

    pub fn metadata(&self, now: u64) -> impl Iterator<Item = (&str, u64, bool)> {
        let current = self.sealing(now);
        self.rows.values().map(move |key| {
            (
                key.id.as_str(),
                key.created,
                current.is_some_and(|k| k.id == key.id),
            )
        })
    }

    /// Apply to a locked transaction snapshot, then publish the committed rows.
    pub fn rotate(&mut self, now: u64, days: u32, end_all: bool) -> Result<bool, Error> {
        if !(1..=90).contains(&days) {
            return Err(Error::Settings);
        }
        let (&last, key) = self.rows.last_key_value().ok_or(Error::Unavailable)?;
        let age = now.checked_sub(key.created).ok_or(Error::Unavailable)?;
        let due = end_all || age >= u64::from(days) * DAY;
        if due {
            if last >= MAX_ID {
                return Err(Error::Unavailable);
            }
            let created = if end_all {
                now.checked_sub(DELAY).ok_or(Error::Unavailable)?
            } else {
                now
            };
            let next = Key::generate(last + 1, created)?;
            if end_all {
                self.rows.clear();
            }
            self.rows.insert(last + 1, next);
        }
        // A delayed key needs its predecessor even after a prolonged jobs outage.
        let current = self.sealing(now).ok_or(Error::Unavailable)?.id.clone();
        let before = self.rows.len();
        self.rows.retain(|_, key| {
            key.id == current || now.saturating_sub(key.created) <= (u64::from(days) + 31) * DAY
        });
        Ok(due || self.rows.len() != before)
    }

    pub(super) fn contains(&self, kid: &str) -> bool {
        kid.parse::<u32>()
            .ok()
            .and_then(|n| self.rows.get(&n))
            .is_some_and(|k| k.id == kid)
    }

    pub(super) fn sealing(&self, now: u64) -> Option<&Key> {
        self.rows
            .values()
            .rev()
            .find(|k| now.saturating_sub(k.created) >= DELAY)
    }

    pub(super) fn open<T: DeserializeOwned>(&self, kind: &str, sealed: &str) -> Option<(&Key, T)> {
        let id = crate::kid_of(kind, sealed)?;
        let key = self.rows.get(&id.parse::<u32>().ok()?)?;
        if id != key.id {
            return None;
        }
        let bytes = crate::open_with(|_| Some(key.bytes()), kind, sealed)?;
        Some((key, serde_json::from_slice(&bytes).ok()?))
    }
}

#[derive(Default)]
pub struct Reload {
    loaded: Option<u64>,
    last_miss: Option<u64>,
}

impl Reload {
    /// Reserve a reload attempt before scheduling it, including on unknown key ids.
    pub fn due(&mut self, now: u64, unknown_key: bool) -> bool {
        let regular = self.loaded.is_none_or(|at| now.saturating_sub(at) >= 60);
        let miss = unknown_key && self.last_miss.is_none_or(|at| now.saturating_sub(at) >= 5);
        if regular || miss {
            self.loaded = Some(now);
            self.last_miss = Some(now);
        }
        regular || miss
    }
}
