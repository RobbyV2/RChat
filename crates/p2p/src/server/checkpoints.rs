//! Progress of a server checkpoint. Chunk sizes count UTF-16 units on the wire, so the
//! browser keeps its actual string fragments (a split can bisect a surrogate pair).
use serde::Deserialize;

pub const CHUNK: usize = 64 * 1024;

#[derive(Default)]
pub struct Fetch {
    source: String,
    total: usize,
    next: usize,
    size: usize,
}
#[derive(PartialEq, Eq, Debug)]
pub enum Progress {
    Refuse,
    More(usize),
    Adopt,
}
impl Fetch {
    pub fn take(&mut self, from: &str, at: usize, n: usize, size: usize, max: usize) -> Progress {
        if n == 0 || n > max / CHUNK + 1 || size > CHUNK || at >= n {
            return Progress::Refuse;
        }
        if at == 0 {
            *self = Self {
                source: from.into(),
                total: n,
                ..Self::default()
            };
        }
        if self.source != from
            || self.total != n
            || self.next != at
            || size > max.saturating_sub(self.size)
        {
            return Progress::Refuse;
        }
        self.size += size;
        self.next += 1;
        if self.next < n {
            Progress::More(self.next)
        } else {
            Progress::Adopt
        }
    }
}

#[derive(Deserialize)]
pub struct Offer {
    pub building: bool,
    pub verifying: bool,
    pub owner: bool,
    pub joined: bool,
    pub count: usize,
    pub min: usize,
    pub now: f64,
    pub last: Option<f64>,
    pub interval: f64,
    pub heads: Vec<String>,
    pub served: Option<String>,
}
impl Offer {
    pub fn key(mut self) -> Option<String> {
        if self.building
            || self.verifying
            || !self.owner
            || !self.joined
            || self.count < self.min
            || self.last.is_some_and(|t| self.now - t < self.interval)
        {
            return None;
        }
        self.heads.sort_unstable();
        let key = self.heads.join(",");
        (self.served.as_ref() != Some(&key)).then_some(key)
    }
}

#[derive(Deserialize)]
pub struct Request {
    pub joining: bool,
    pub busy: bool,
    pub verifying: bool,
    pub refused: Option<f64>,
    pub count: usize,
}
impl Request {
    pub fn wanted(&self, now: f64, retry: f64) -> bool {
        self.joining
            && !self.busy
            && !self.verifying
            && self.count <= 1
            && self.refused.is_none_or(|at| now - at >= retry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accept_only_contiguous_bounded_fragments_from_one_source() {
        let mut f = Fetch::default();
        assert_eq!(f.take("a", 0, 2, 1, CHUNK), Progress::More(1));
        assert_eq!(f.take("b", 1, 2, 1, CHUNK), Progress::Refuse);
        assert_eq!(f.take("a", 1, 3, 1, CHUNK), Progress::Refuse);
        assert_eq!(f.take("a", 1, 2, CHUNK, CHUNK), Progress::Refuse);
        assert_eq!(f.take("a", 1, 2, CHUNK - 1, CHUNK), Progress::Adopt);
        assert_eq!(f.take("a", 2, 2, 0, CHUNK), Progress::Refuse);
        assert_eq!(f.take("b", 0, 1, CHUNK, CHUNK), Progress::Adopt);
    }
}
