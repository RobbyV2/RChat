//! A future that turns a panic while polling into an error, like `FutureExt::catch_unwind`,
//! and the pausable deadline of one handler call.

use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

pub struct Caught<F> {
    inner: Pin<Box<F>>,
}

pub fn caught<F: Future>(f: F) -> Caught<F> {
    Caught { inner: Box::pin(f) }
}

impl<F: Future> Future for Caught<F> {
    type Output = Result<F::Output, ()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let inner = &mut self.inner;
        match catch_unwind(AssertUnwindSafe(|| inner.as_mut().poll(cx))) {
            Ok(Poll::Ready(v)) => Poll::Ready(Ok(v)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(_) => Poll::Ready(Err(())),
        }
    }
}

/// A handler call's deadline, which an around handler's `next` can pause: while the inner
/// chain runs the handler's own clock stops, so an outer handler is never timed out for an
/// inner one's time. `budget` is the point's deadline, also the limit on the handler's own
/// poll time.
#[derive(Clone)]
pub struct Clock {
    until: tokio::sync::watch::Sender<Option<tokio::time::Instant>>,
    pub budget: Duration,
}

impl Clock {
    pub fn new(budget: Duration) -> Clock {
        Clock {
            until: tokio::sync::watch::channel(Some(tokio::time::Instant::now() + budget)).0,
            budget,
        }
    }

    /// Only the inner host task may pause a deadline. Its guard resumes the
    /// clock even when the plugin discarded the future waiting for the result.
    pub(crate) fn pause(&self) -> Option<Paused> {
        let now = tokio::time::Instant::now();
        let deadline = (*self.until.borrow())?;
        if deadline <= now {
            return None;
        }
        self.until.send_replace(None);
        Some(Paused {
            clock: self.clone(),
            left: deadline - now,
        })
    }

    pub(crate) async fn expired(&self) {
        let mut until = self.until.subscribe();
        loop {
            let deadline = *until.borrow_and_update();
            if let Some(at) = deadline {
                tokio::select! {
                    biased;
                    _ = until.changed() => continue,
                    _ = tokio::time::sleep_until(at) => return,
                }
            } else if until.changed().await.is_err() {
                return;
            }
        }
    }
}

pub(crate) struct Paused {
    clock: Clock,
    left: Duration,
}

impl Drop for Paused {
    fn drop(&mut self) {
        self.clock
            .until
            .send_replace(Some(tokio::time::Instant::now() + self.left));
    }
}
