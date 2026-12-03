//! The store's lock, and who holds it.
//!
//! The lock is not reentrant: a thread that takes it again while holding
//! it waits on itself forever, and every later call waits behind it. So a
//! second take on the same thread fails at once, naming both places, and
//! the core can ask who has held the lock too long and log it.

use std::cell::RefCell;
use std::panic::Location;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::rpc::RpcError;
use crate::store::Store;

thread_local! {
    /// The locks this thread holds, by address.
    static HELD: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Who holds the lock: where it was taken, on which thread, since when.
#[derive(Debug, Clone)]
pub struct Holder {
    pub at: &'static Location<'static>,
    pub thread: String,
    pub since: Instant,
}

impl std::fmt::Display for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "thread `{}` at {} for {:.1}s",
            self.thread,
            self.at,
            self.since.elapsed().as_secs_f64()
        )
    }
}

#[derive(Debug)]
pub struct StoreLock {
    store: Mutex<Store>,
    holder: Mutex<Option<Holder>>,
}

/// The store, held. Dropping it lets go.
pub struct Held<'a> {
    guard: MutexGuard<'a, Store>,
    lock: &'a StoreLock,
}

impl StoreLock {
    pub fn new(store: Store) -> Self {
        StoreLock {
            store: Mutex::new(store),
            holder: Mutex::new(None),
        }
    }

    fn key(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }

    fn holder_slot(&self) -> MutexGuard<'_, Option<Holder>> {
        self.holder.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take the lock at `at`. Refused, rather than waiting forever, when
    /// this thread already holds it.
    pub fn take(&self, at: &'static Location<'static>) -> Result<Held<'_>, RpcError> {
        let key = self.key();
        if HELD.with(|h| h.borrow().contains(&key)) {
            let first = self
                .holder_slot()
                .as_ref()
                .map_or_else(|| "?".to_owned(), ToString::to_string);
            let message = format!(
                "the store's lock was taken again at {at} by the thread that holds it \
                 ({first}); it is not reentrant, so this would have frozen the core"
            );
            eprintln!("{} {message}", crate::now_ms());
            debug_assert!(false, "{message}");
            return Err(RpcError::internal(message));
        }
        let guard = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        HELD.with(|h| h.borrow_mut().push(key));
        *self.holder_slot() = Some(Holder {
            at,
            thread: std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_owned(),
            since: Instant::now(),
        });
        Ok(Held { guard, lock: self })
    }

    /// Who has held the lock for at least `long`, if anyone.
    pub fn held_longer_than(&self, long: Duration) -> Option<Holder> {
        self.holder_slot()
            .as_ref()
            .filter(|h| h.since.elapsed() >= long)
            .cloned()
    }
}

impl std::ops::Deref for Held<'_> {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.guard
    }
}

impl std::ops::DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Store {
        &mut self.guard
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        // Cleared while the store is still held, so a holder named is
        // always the one holding it.
        *self.lock.holder_slot() = None;
        let key = self.lock.key();
        HELD.with(|h| h.borrow_mut().retain(|k| *k != key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock() -> StoreLock {
        StoreLock::new(Store::open_in_memory(&[]).unwrap())
    }

    #[test]
    #[cfg_attr(debug_assertions, should_panic(expected = "not reentrant"))]
    fn taking_the_lock_twice_on_one_thread_is_refused_not_a_freeze() {
        let lock = lock();
        let _first = lock.take(Location::caller()).unwrap();
        let again = lock.take(Location::caller());
        assert!(again.is_err());
    }

    #[test]
    fn a_long_hold_names_its_holder_and_letting_go_clears_it() {
        let lock = lock();
        let held = lock.take(Location::caller()).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let holder = lock.held_longer_than(Duration::from_millis(20)).unwrap();
        assert!(holder.at.file().ends_with("held.rs"), "{holder}");
        drop(held);
        assert!(lock.held_longer_than(Duration::ZERO).is_none());
        let _again = lock.take(Location::caller()).unwrap();
    }
}
