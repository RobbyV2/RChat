//! Sets of causes as bit masks of any width: the worlds of a stratum's cascade.

use std::ops::{BitAnd, BitOr, BitXor};

/// A set of cause indices. Kept without trailing zero words, so equal sets compare and hash
/// alike.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct W(Vec<u64>);

impl W {
    pub fn empty() -> W {
        W(Vec::new())
    }
    pub fn bit(i: usize) -> W {
        let mut v = vec![0u64; (i >> 6) + 1];
        v[i >> 6] = 1 << (i & 63);
        W(v)
    }
    /// Every index below `n`.
    pub fn below(n: usize) -> W {
        let mut v = vec![u64::MAX; n >> 6];
        if n & 63 != 0 {
            v.push((1u64 << (n & 63)) - 1);
        }
        W(v).trim()
    }
    pub fn of(is: &[usize]) -> W {
        let mut out = W::empty();
        for &i in is {
            out.set(i);
        }
        out
    }
    pub fn set(&mut self, i: usize) {
        if self.0.len() <= i >> 6 {
            self.0.resize((i >> 6) + 1, 0);
        }
        self.0[i >> 6] |= 1 << (i & 63);
    }
    pub fn is_zero(&self) -> bool {
        self.0.is_empty()
    }
    /// self ∖ other
    pub fn minus(&self, other: &W) -> W {
        W(self
            .0
            .iter()
            .enumerate()
            .map(|(k, a)| a & !other.0.get(k).copied().unwrap_or(0))
            .collect())
        .trim()
    }
    /// self ⊆ other
    pub fn within(&self, other: &W) -> bool {
        self.minus(other).is_zero()
    }
    pub fn meets(&self, other: &W) -> bool {
        self.0.iter().zip(&other.0).any(|(a, b)| a & b != 0)
    }
    fn trim(mut self) -> W {
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
        self
    }
}

impl BitOr for &W {
    type Output = W;
    fn bitor(self, o: &W) -> W {
        let n = self.0.len().max(o.0.len());
        W((0..n)
            .map(|k| self.0.get(k).copied().unwrap_or(0) | o.0.get(k).copied().unwrap_or(0))
            .collect())
    }
}

impl BitAnd for &W {
    type Output = W;
    fn bitand(self, o: &W) -> W {
        W(self.0.iter().zip(&o.0).map(|(a, b)| a & b).collect()).trim()
    }
}

impl BitXor for &W {
    type Output = W;
    fn bitxor(self, o: &W) -> W {
        let n = self.0.len().max(o.0.len());
        W((0..n)
            .map(|k| self.0.get(k).copied().unwrap_or(0) ^ o.0.get(k).copied().unwrap_or(0))
            .collect())
        .trim()
    }
}

#[cfg(test)]
mod tests {
    use super::W;

    #[test]
    fn sets_of_any_width() {
        let a = W::of(&[1, 70, 130]);
        let b = W::of(&[70]);
        assert!(b.within(&a));
        assert!(!a.within(&b));
        assert_eq!(&a & &b, b);
        assert_eq!(&(&a ^ &b) | &b, a);
        assert_eq!(a.minus(&a), W::empty());
        assert_eq!(W::below(65), &W::below(64) | &W::bit(64));
        assert!(W::below(0).is_zero());
        assert!(a.meets(&b));
    }
}
