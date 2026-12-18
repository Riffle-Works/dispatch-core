//! Batches: many writes on one thread in one transaction, their events
//! held until it commits.

use std::cell::RefCell;
use std::panic::Location;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::Kernel;
use crate::events::Event;
use crate::rpc::RpcError;

/// Which events stay unsent.
type Quiet = Rc<dyn Fn(&Event) -> bool>;

thread_local! {
    /// The events of each batch open on this thread, by kernel address,
    /// sent once the batch commits.
    static PENDING: RefCell<Vec<(usize, Vec<Event>)>> = const { RefCell::new(Vec::new()) };
    /// The events each kernel keeps from subscribers for writes on this
    /// thread, while [`Kernel::quietly`] runs.
    static QUIET: RefCell<Vec<(usize, Quiet)>> = const { RefCell::new(Vec::new()) };
}

/// Whether `kernel` keeps `event` from subscribers on this thread now.
pub(super) fn hushed(kernel: &Kernel, event: &Event) -> bool {
    let key = kernel.key();
    let quiet: Vec<Quiet> = QUIET.with(|q| {
        q.borrow()
            .iter()
            .filter(|(k, _)| *k == key)
            .map(|(_, f)| f.clone())
            .collect()
    });
    quiet.iter().any(|f| f(event))
}

/// Keep a batched write's events for its batch.
pub(super) fn hold(kernel: &Kernel, events: Vec<Event>) {
    let key = kernel.key();
    PENDING.with(|p| {
        if let Some((_, held)) = p.borrow_mut().iter_mut().find(|(k, _)| *k == key) {
            held.extend(events);
        }
    });
}

/// Takes a [`Kernel::quietly`] run's filter off when it ends, even by a panic.
struct Off(usize, Quiet);
impl Drop for Off {
    fn drop(&mut self) {
        QUIET.with(|q| {
            let mut q = q.borrow_mut();
            if let Some(at) = q
                .iter()
                .rposition(|(k, f)| *k == self.0 && Rc::ptr_eq(f, &self.1))
            {
                q.remove(at);
            }
        });
    }
}

impl Kernel {
    pub(super) fn key(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }

    /// Run `f` with every write it makes on this thread in one
    /// transaction, committed when `f` returns, whatever it returns: a
    /// write that failed was undone alone, and the rest stay. Until then
    /// the store is this thread's, and every other caller waits, so keep
    /// `f` short (a page of work) and never wait in it on another thread
    /// that needs the store. Each event the writes emitted is numbered and
    /// kept as usual, but sent to subscribers only if `quiet` lets it: a
    /// batch says what it did in its own event instead of one per change.
    /// A batch inside a batch is part of it.
    #[track_caller]
    pub fn batch<T>(
        &self,
        quiet: impl Fn(&Event) -> bool,
        f: impl FnOnce() -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        if self.store.lent_here() {
            return f();
        }
        let lent = self.store.lend(Location::caller())?;
        self.lock()?.conn().execute_batch("BEGIN")?;
        let key = self.key();
        PENDING.with(|p| {
            let mut p = p.borrow_mut();
            p.retain(|(k, _)| *k != key);
            p.push((key, Vec::new()));
        });
        let out = f();
        let events = PENDING.with(|p| {
            let mut p = p.borrow_mut();
            let at = p.iter().position(|(k, _)| *k == key);
            at.map(|i| p.remove(i).1).unwrap_or_default()
        });
        self.lock()?.conn().execute_batch("COMMIT")?;
        self.commits.fetch_add(1, Ordering::Relaxed);
        for event in events.into_iter().filter(|e| !quiet(e) && !hushed(self, e)) {
            let _ = self.bus.send(Arc::new(event));
        }
        drop(lent);
        out
    }

    /// Run `f` with the events its writes on this thread emit kept from
    /// subscribers where `quiet` says: numbered and kept in the log as
    /// usual, but not sent. For work that says what it did once, in its
    /// own event, rather than once per change.
    pub fn quietly<T>(&self, quiet: impl Fn(&Event) -> bool + 'static, f: impl FnOnce() -> T) -> T {
        let key = self.key();
        let quiet: Quiet = Rc::new(quiet);
        QUIET.with(|q| q.borrow_mut().push((key, quiet.clone())));
        let _off = Off(key, quiet);
        f()
    }

    /// Transactions committed since the kernel opened; a batch counts once.
    pub fn commits(&self) -> u64 {
        self.commits.load(Ordering::Relaxed)
    }
}
