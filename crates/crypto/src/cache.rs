//! Decoded objects kept by their bytes, so a key met again is not decoded again.

use crate::Error;
use std::collections::BTreeMap;

/// Up to a number of decoded objects. When full, the one unused for longest goes.
pub struct Cache<T> {
    capacity: usize,
    decode: fn(&[u8]) -> Result<T, Error>,
    tick: u64,
    held: BTreeMap<Vec<u8>, (u64, T)>,
}

impl<T> Cache<T> {
    pub fn new(capacity: usize, decode: fn(&[u8]) -> Result<T, Error>) -> Cache<T> {
        Cache {
            capacity: capacity.max(1),
            decode,
            tick: 0,
            held: BTreeMap::new(),
        }
    }

    /// What `bytes` decode to. Bytes that do not decode are not kept.
    pub fn get(&mut self, bytes: &[u8]) -> Result<&T, Error> {
        self.tick += 1;
        if !self.held.contains_key(bytes) {
            let value = (self.decode)(bytes)?;
            if self.held.len() >= self.capacity {
                let oldest = self
                    .held
                    .iter()
                    .min_by_key(|(_, (used, _))| *used)
                    .map(|(key, _)| key.clone());
                if let Some(oldest) = oldest {
                    self.held.remove(&oldest);
                }
            }
            self.held.insert(bytes.to_vec(), (self.tick, value));
        }
        let tick = self.tick;
        let (used, value) = self.held.get_mut(bytes).ok_or(Error::Malformed)?;
        *used = tick;
        Ok(value)
    }

    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Suite;
    use crate::sig::{SigningKey, VerifyingKey};

    fn key(n: u8) -> Vec<u8> {
        SigningKey::from_seed(Suite::C1, &[n; 32])
            .verifying_key()
            .encode()
    }

    #[test]
    fn a_full_cache_drops_the_key_unused_for_longest() {
        let mut cache = Cache::new(2, VerifyingKey::decode);
        assert!(cache.is_empty());
        let (a, b, c) = (key(1), key(2), key(3));
        assert_eq!(cache.get(&a).map(|k| k.encode()), Ok(a.clone()));
        assert!(cache.get(&b).is_ok());
        assert!(cache.get(&a).is_ok());
        assert!(cache.get(&c).is_ok());
        assert_eq!(cache.len(), 2);
        assert!(cache.held.contains_key(&a));
        assert!(cache.held.contains_key(&c));
        assert!(!cache.held.contains_key(&b));
    }

    #[test]
    fn bytes_that_do_not_decode_are_not_kept() {
        let mut cache = Cache::new(4, VerifyingKey::decode);
        assert_eq!(cache.get(&[9; 33]).err(), Some(Error::UnknownSuite(9)));
        assert_eq!(cache.get(&[1; 5]).err(), Some(Error::Malformed));
        assert!(cache.is_empty());
    }
}
