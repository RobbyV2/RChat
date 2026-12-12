//! The seal, and the values only the host can make with it.
//!
//! The host takes the process's one `Seal` before any plugin code runs and keeps it in its own
//! static, so in-process restarts (the desktop app's own server, the conformance suite's two
//! servers) reuse it. A plugin that asks later gets `None`, and the tool reports any plugin
//! crate that names `take_seal` as internal tier.
//!
//! - `Gated<T>`: proof that the gate (and every narrow handler) let `viewer` see `value`, for
//!   the call that issued it (a request, a hook call, a job run). Every use checks that the
//!   host is polling that very call on this thread right now (`Gated::bound`): a value kept
//!   for another call, a task the plugin spawned or a thread of its own is refused and
//!   struck. The host also checks the gate and the narrow chain again on every read.
//! - `Stored<O>`: what `next` stored, for one around layer of one call. An around on a store
//!   point can only pass it on (or refuse); one kept from another call is a failure.

use std::cell::Cell;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use crate::{Caller, Refused};

pub struct Seal {
    _private: (),
}

static SEAL: OnceLock<Seal> = OnceLock::new();
static TAKEN: AtomicBool = AtomicBool::new(false);

/// The seal, once per process. Host only.
#[deprecated(note = "host only: a plugin that calls this is built as internal tier")]
pub fn take_seal() -> Option<&'static Seal> {
    match TAKEN.swap(true, Ordering::SeqCst) {
        true => None,
        false => Some(SEAL.get_or_init(|| Seal { _private: () })),
    }
}

thread_local! {
    static POLLING: Cell<Option<u64>> = const { Cell::new(None) };
}

/// The host is polling a handler of call `call` on this thread until this is dropped. The
/// host's poll wrapper (where it meters the handler) sets it around every poll.
pub struct Polling {
    prev: Option<u64>,
    // A poll must restore the thread-local value on the same thread.
    local: PhantomData<Rc<()>>,
}

#[doc(hidden)]
pub fn polling(_seal: &'static Seal, call: u64) -> Polling {
    Polling {
        local: PhantomData,
        prev: POLLING.with(|p| p.replace(Some(call))),
    }
}

impl Drop for Polling {
    fn drop(&mut self) {
        POLLING.with(|p| p.set(self.prev));
    }
}

/// The call the host is polling on this thread, if any.
pub fn polled() -> Option<u64> {
    POLLING.with(Cell::get)
}

/// Whether the `Gated` values of one call may still be used. Only the host revokes.
#[derive(Clone, Debug)]
pub struct Grant {
    call: u64,
    revoked: Arc<AtomicBool>,
}

impl Grant {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, call: u64) -> Grant {
        Grant {
            call,
            revoked: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn call(&self) -> u64 {
        self.call
    }

    pub fn live(&self) -> bool {
        !self.revoked.load(Ordering::SeqCst)
    }

    /// Ends the call: every `Gated` value issued under this grant reads nothing from now on.
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::SeqCst)
    }
}

#[derive(Clone)]
pub struct Gated<T> {
    viewer: Caller,
    value: T,
    grant: Grant,
}

impl<T> Gated<T> {
    pub fn issue(_seal: &'static Seal, viewer: Caller, value: T, grant: &Grant) -> Gated<T> {
        Gated {
            viewer,
            value,
            grant: grant.clone(),
        }
    }

    pub fn viewer(&self) -> &Caller {
        &self.viewer
    }

    pub fn value(&self) -> &T {
        &self.value
    }

    /// May this value be used here, now? Only while the host polls its own call on this
    /// thread (`OtherCall` otherwise: another call, a spawned task, a thread of the plugin's
    /// own) and only while that call runs (`Ended`: only the call's own late handler can see
    /// this, and the host aborts late handlers at their deadline).
    pub fn bound(&self) -> Result<(), Refused> {
        match (polled() == Some(self.grant.call), self.grant.live()) {
            (true, true) => Ok(()),
            (true, false) => Err(Refused::Ended),
            (false, _) => Err(Refused::OtherCall),
        }
    }

    #[doc(hidden)]
    pub fn __grant(&self, _seal: &'static Seal) -> Grant {
        self.grant.clone()
    }
}

#[derive(Clone, Debug)]
pub struct Stored<O> {
    call: u64,
    value: O,
}

impl<O> Stored<O> {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, call: u64, value: O) -> Stored<O> {
        Stored { call, value }
    }

    pub fn get(&self) -> &O {
        &self.value
    }

    #[doc(hidden)]
    pub fn __parts(self) -> (u64, O) {
        (self.call, self.value)
    }
}
