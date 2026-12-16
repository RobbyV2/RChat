//! Randomness, handed in by the host.

use rchat_crypto::hash::sha256;

/// Where nonces, keys and ids come from. A host gives the system's; tests give a fixed one.
pub trait Rng {
    fn fill(&self, out: &mut [u8]);

    fn bytes<const N: usize>(&self) -> [u8; N]
    where
        Self: Sized,
    {
        let mut out = [0u8; N];
        self.fill(&mut out);
        out
    }
}

/// The system's randomness.
pub struct SystemRng;

impl Rng for SystemRng {
    fn fill(&self, out: &mut [u8]) {
        rchat_crypto::random::fill(out).expect("the system gives random bytes");
    }
}

/// The same bytes on every run, as the shared vectors draw them: draw `n`, counted from 0, is
/// SHA-256 of `rchat-p2p-vector random <label> <n>` for every 32 bytes asked for, cut to the
/// length asked.
pub struct FixedRng {
    label: String,
    next: std::cell::Cell<u64>,
    drawn: std::cell::RefCell<Vec<Vec<u8>>>,
}

impl FixedRng {
    pub fn new(label: &str) -> FixedRng {
        FixedRng {
            label: label.to_string(),
            next: std::cell::Cell::new(0),
            drawn: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// Every draw since the last call, in order.
    pub fn taken(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.drawn.borrow_mut())
    }
}

impl Rng for FixedRng {
    fn fill(&self, out: &mut [u8]) {
        for part in out.chunks_mut(32) {
            let n = self.next.get();
            self.next.set(n + 1);
            let block = sha256(format!("rchat-p2p-vector random {} {n}", self.label).as_bytes());
            part.copy_from_slice(&block[..part.len()]);
        }
        self.drawn.borrow_mut().push(out.to_vec());
    }
}

impl<R: Rng + ?Sized> Rng for &R {
    fn fill(&self, out: &mut [u8]) {
        (**self).fill(out)
    }
}

impl<R: Rng + ?Sized> Rng for std::rc::Rc<R> {
    fn fill(&self, out: &mut [u8]) {
        (**self).fill(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_source_repeats_and_counts_per_block() {
        let a = FixedRng::new("x");
        let b = FixedRng::new("x");
        let first: [u8; 16] = a.bytes();
        let long: [u8; 64] = a.bytes();
        assert_eq!(first, b.bytes::<16>());
        assert_eq!(long, b.bytes::<64>());
        assert_ne!(long[..32], long[32..]);
        assert_ne!(first[..], FixedRng::new("y").bytes::<16>()[..]);
        assert_eq!(a.taken().len(), 2);
        assert!(a.taken().is_empty());
        assert_eq!(first, sha256(b"rchat-p2p-vector random x 0")[..16]);
    }
}
