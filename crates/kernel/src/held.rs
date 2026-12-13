//! The store's lock, and who holds it.
//!
//! The lock is not reentrant: a thread that takes it again while holding
//! it waits on itself forever, and every later call waits behind it. So a
//! second take on the same thread fails at once, naming both places, and
//! the core can ask who has held the lock too long and log it.

use std::cell::RefCell;
use std::panic::Location;
use std::sync::atomic::{AtomicU64, Ordering};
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

/// At most one slow-hold line per this long.
const SLOW_LOG_EVERY: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct StoreLock {
    store: Mutex<Store>,
    holder: Mutex<Option<Holder>>,
    /// Holds at least this many ms are logged on release; 0 logs none.
    slow_ms: AtomicU64,
    /// When a slow hold was last logged, and how many were not since.
    slow_told: Mutex<(Option<Instant>, u64)>,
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
            slow_ms: AtomicU64::new(0),
            slow_told: Mutex::new((None, 0)),
        }
    }

    /// Log each hold of at least `long` when it ends, naming where it was
    /// taken, at most once per [`SLOW_LOG_EVERY`].
    pub fn log_holds_over(&self, long: Duration) {
        let ms = u64::try_from(long.as_millis()).unwrap_or(u64::MAX).max(1);
        self.slow_ms.store(ms, Ordering::Relaxed);
    }

    /// The line to log for a hold that has just ended, if it was slow and
    /// one is due.
    fn slow_line(&self, holder: &Holder) -> Option<String> {
        let slow = self.slow_ms.load(Ordering::Relaxed);
        let held = holder.since.elapsed();
        if slow == 0 || held < Duration::from_millis(slow) {
            return None;
        }
        let mut told = self
            .slow_told
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if told.0.is_some_and(|at| at.elapsed() < SLOW_LOG_EVERY) {
            told.1 += 1;
            return None;
        }
        let skipped = std::mem::take(&mut told.1);
        told.0 = Some(Instant::now());
        let more = if skipped > 0 {
            format!(" ({skipped} more slow holds since the last line)")
        } else {
            String::new()
        };
        Some(format!(
            "the store was held {}ms by thread `{}` at {}{more}",
            held.as_millis(),
            holder.thread,
            holder.at
        ))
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
        let holder = self.lock.holder_slot().take();
        if let Some(line) = holder.and_then(|h| self.lock.slow_line(&h)) {
            eprintln!("{} {line}", crate::now_ms());
        }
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
    fn a_slow_hold_is_told_once_per_interval() {
        let lock = lock();
        let fast = Holder {
            at: Location::caller(),
            thread: "t".into(),
            since: Instant::now(),
        };
        assert!(lock.slow_line(&fast).is_none(), "off until asked");
        lock.log_holds_over(Duration::from_millis(20));
        assert!(lock.slow_line(&fast).is_none(), "fast holds are not told");
        let slow = Holder {
            since: Instant::now()
                .checked_sub(Duration::from_millis(30))
                .unwrap(),
            ..fast
        };
        let line = lock.slow_line(&slow).unwrap();
        assert!(line.contains("held.rs") && line.contains("`t`"), "{line}");
        assert!(lock.slow_line(&slow).is_none(), "rate-limited");
        lock.slow_told.lock().unwrap().0 = None;
        assert!(lock.slow_line(&slow).unwrap().contains("1 more"));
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
