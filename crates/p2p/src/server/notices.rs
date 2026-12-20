//! Device-local feedback for one room. Nothing enters the event store or the network.
use std::collections::VecDeque;

const KEPT: usize = 100;

pub struct Notices<T>(VecDeque<(String, T)>);

impl<T> Default for Notices<T> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<T> Notices<T> {
    pub fn keep(&mut self, id: String, value: T) -> bool {
        if self.0.iter().any(|(key, _)| *key == id) {
            return false;
        }
        if self.0.len() == KEPT {
            self.0.pop_front();
        }
        self.0.push_back((id, value));
        true
    }

    pub fn dismiss(&mut self, id: &str) -> bool {
        let Some(i) = self.0.iter().position(|(key, _)| key == id) else {
            return false;
        };
        self.0.remove(i);
        true
    }

    pub fn rows(&self) -> impl Iterator<Item = &T> {
        self.0.iter().map(|(_, row)| row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicates_do_not_refresh_or_replace_a_notice() {
        let mut notices = Notices::default();
        for i in 0..KEPT {
            assert!(notices.keep(i.to_string(), i));
        }
        assert!(!notices.keep("0".into(), 500));
        assert!(notices.keep("last".into(), KEPT));
        assert!(!notices.dismiss("0"));
        assert!(notices.dismiss("1"));
        assert_eq!(
            notices.rows().copied().collect::<Vec<_>>(),
            (2..=KEPT).collect::<Vec<_>>()
        );
    }
}
