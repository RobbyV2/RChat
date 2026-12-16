//! Turns: steps on the same key run one after another, in the order they asked, while steps on
//! other keys run between them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::poll_fn;
use std::task::{Poll, Waker};

#[derive(Default)]
struct Line {
    next: u64,
    serving: u64,
    waiting: Vec<Waker>,
}

#[derive(Default)]
pub struct Turns {
    lines: RefCell<HashMap<String, Line>>,
}

/// A turn held; the next step on its key goes when it is dropped.
pub struct Turn<'a> {
    turns: &'a Turns,
    key: String,
}

impl Turns {
    pub async fn take(&self, key: &str) -> Turn<'_> {
        let ticket = {
            let mut lines = self.lines.borrow_mut();
            let line = lines.entry(key.to_owned()).or_default();
            line.next += 1;
            line.next - 1
        };
        poll_fn(|cx| {
            let mut lines = self.lines.borrow_mut();
            let line = lines.entry(key.to_owned()).or_default();
            match line.serving == ticket {
                true => Poll::Ready(()),
                false => {
                    line.waiting.push(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await;
        Turn {
            turns: self,
            key: key.to_owned(),
        }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let waiting = {
            let mut lines = self.turns.lines.borrow_mut();
            let Some(line) = lines.get_mut(&self.key) else {
                return;
            };
            line.serving += 1;
            let waiting = std::mem::take(&mut line.waiting);
            if line.serving == line.next {
                lines.remove(&self.key);
            }
            waiting
        };
        for w in waiting {
            w.wake();
        }
    }
}
