//! The threads the server's work runs on. Each has the same stack on every platform, whatever
//! size the platform gives a thread itself: a main thread has 8 MiB on Linux and 1 MiB on
//! Windows.

use std::future::Future;

use tokio::runtime::Runtime;

/// The stack of a thread that runs the server's work, in bytes.
pub const STACK: usize = 8 * 1024 * 1024;

/// A thread with [`STACK`].
pub fn thread() -> std::thread::Builder {
    std::thread::Builder::new().stack_size(STACK)
}

/// A multi-thread runtime with its drivers on. Its worker and blocking threads have [`STACK`].
pub fn runtime() -> tokio::runtime::Builder {
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder.enable_all().thread_stack_size(STACK);
    builder
}

/// Runs `work` to its end on a thread of its own, named `name`, with `stack` bytes of stack, and
/// waits for it.
pub fn run<T: Send>(
    name: &str,
    stack: usize,
    work: impl FnOnce() -> T + Send,
) -> std::io::Result<T> {
    std::thread::scope(|scope| {
        let ran = std::thread::Builder::new()
            .name(name.into())
            .stack_size(stack)
            .spawn_scoped(scope, work)?
            .join();
        Ok(ran.unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

/// Makes the future of `work` and runs it to its end on `runtime`, both on a thread named `name`
/// with [`STACK`], and waits for it. The caller's own stack holds neither.
pub fn block_on<W, F>(runtime: &Runtime, name: &str, work: W) -> std::io::Result<F::Output>
where
    W: FnOnce() -> F + Send,
    F: Future,
    F::Output: Send,
{
    run(name, STACK, || runtime.block_on(work()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// More stack than a thread has unless its size is set: tokio's and the standard library's
    /// threads have 2 MiB, and a main thread has from 1 MiB.
    const DEEP: usize = STACK / 2;

    /// Calls itself until the stack is `DEEP` below `top`, and answers how far below it got.
    #[inline(never)]
    fn dig(top: usize) -> usize {
        let frame = std::hint::black_box([0u8; 1024]);
        let below = top.abs_diff(frame.as_ptr().addr());
        let reached = match below >= DEEP {
            true => below,
            false => dig(top),
        };
        std::hint::black_box(&frame);
        reached
    }

    /// Whether the current thread has `DEEP` of stack left, found by using it.
    fn deep() -> bool {
        let top = 0u8;
        dig(std::ptr::from_ref(&top).addr()) >= DEEP
    }

    #[test]
    fn the_driving_thread_the_workers_and_the_blocking_threads_have_the_stack() {
        let runtime = runtime().worker_threads(1).build().expect("runtime");
        let had = block_on(&runtime, "driving", || async {
            assert_eq!(std::thread::current().name(), Some("driving"));
            let worker = tokio::spawn(async { deep() }).await.expect("worker");
            let blocking = tokio::task::spawn_blocking(deep).await.expect("blocking");
            [deep(), worker, blocking]
        })
        .expect("a thread");
        assert_eq!(had, [true; 3]);
    }

    #[test]
    fn a_panic_of_the_work_reaches_the_caller() {
        let runtime = runtime().worker_threads(1).build().expect("runtime");
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            block_on(&runtime, "failing", || async { panic!("the work fails") })
        }));
        let panic = caught.expect_err("a panic");
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"the work fails"));
    }
}
