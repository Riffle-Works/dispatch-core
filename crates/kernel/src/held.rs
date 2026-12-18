//! The store's lock, and who holds it.
//!
//! The lock is not reentrant: a thread that takes it again while holding
//! it waits on itself forever, and every later call waits behind it. So a
//! second take on the same thread fails at once, naming both places, and
//! the core can ask who has held the lock too long and log it.
//!
//! A batch ([`StoreLock::lend`]) keeps the store on one thread across many
//! takes: that thread takes it again at once, and every other waits until
//! the batch gives it back.

use std::cell::RefCell;
use std::panic::Location;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::rpc::RpcError;
use crate::store::Store;

thread_local! {
    /// The locks this thread holds, by address.
    static HELD: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// The stores lent to a batch on this thread, by their lock's address:
    /// `None` while a take on this thread has it out.
    static LENT: RefCell<Vec<(usize, Option<Store>)>> = const { RefCell::new(Vec::new()) };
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
    /// The store, held by whoever holds this mutex, as before batches; or
    /// `None` while it is lent to a batch on one thread.
    store: Mutex<Option<Store>>,
    /// Told when a batch gives the store back.
    back: Condvar,
    holder: Mutex<Option<Holder>>,
    /// Holds at least this many ms are logged on release; 0 logs none.
    slow_ms: AtomicU64,
    /// When a slow hold was last logged, and how many were not since.
    slow_told: Mutex<(Option<Instant>, u64)>,
}

/// The store, held. Dropping it lets go.
pub struct Held<'a> {
    how: How<'a>,
    lock: &'a StoreLock,
}

/// How a hold has the store.
enum How<'a> {
    /// The mutex is held, and the store is in it: an ordinary take, handed
    /// straight to the next waiter on release.
    Guard(MutexGuard<'a, Option<Store>>),
    /// Taken from this thread's batch, and given back to it.
    Lent(Option<Store>),
}

/// The store lent to this thread's batch. Dropping it gives it back, with
/// any transaction still open rolled back.
pub struct Lent<'a> {
    lock: &'a StoreLock,
}

impl StoreLock {
    pub fn new(store: Store) -> Self {
        StoreLock {
            store: Mutex::new(Some(store)),
            back: Condvar::new(),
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
        if let Some(store) = LENT.with(|l| {
            let mut l = l.borrow_mut();
            l.iter_mut()
                .find(|(k, _)| *k == key)
                .and_then(|(_, s)| s.take())
        }) {
            HELD.with(|h| h.borrow_mut().push(key));
            return Ok(Held {
                how: How::Lent(Some(store)),
                lock: self,
            });
        }
        let guard = self.wait_in();
        HELD.with(|h| h.borrow_mut().push(key));
        self.hold(at);
        Ok(Held {
            how: How::Guard(guard),
            lock: self,
        })
    }

    /// The mutex, once the store is in it: at once unless a batch on
    /// another thread has it lent.
    fn wait_in(&self) -> MutexGuard<'_, Option<Store>> {
        let mut slot = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        while slot.is_none() {
            slot = self.back.wait(slot).unwrap_or_else(PoisonError::into_inner);
        }
        slot
    }

    fn hold(&self, at: &'static Location<'static>) {
        *self.holder_slot() = Some(Holder {
            at,
            thread: std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_owned(),
            since: Instant::now(),
        });
    }

    /// Forget the holder, logging a slow hold. Called while the store is
    /// still held, so a holder named is always the one holding it.
    fn let_go(&self) {
        let holder = self.holder_slot().take();
        if let Some(line) = holder.and_then(|h| self.slow_line(&h)) {
            eprintln!("{} {line}", crate::now_ms());
        }
    }

    /// Put a lent store back and wake everyone waiting for it.
    fn give_back(&self, store: Store) {
        self.let_go();
        *self.store.lock().unwrap_or_else(PoisonError::into_inner) = Some(store);
        self.back.notify_all();
    }

    /// Whether this thread has the store lent to a batch.
    pub fn lent_here(&self) -> bool {
        let key = self.key();
        LENT.with(|l| l.borrow().iter().any(|(k, _)| *k == key))
    }

    /// Lend the store to this thread until the answer is dropped: takes on
    /// this thread get it at once, every other thread waits. Refused when
    /// this thread holds or has already lent it.
    pub fn lend(&self, at: &'static Location<'static>) -> Result<Lent<'_>, RpcError> {
        let key = self.key();
        if self.lent_here() || HELD.with(|h| h.borrow().contains(&key)) {
            return Err(RpcError::internal(format!(
                "the store was lent at {at} on a thread that already has it"
            )));
        }
        let store = self.wait_in().take().expect("in");
        self.hold(at);
        LENT.with(|l| l.borrow_mut().push((key, Some(store))));
        Ok(Lent { lock: self })
    }

    /// Who has held the lock for at least `long`, if anyone.
    pub fn held_longer_than(&self, long: Duration) -> Option<Holder> {
        self.holder_slot()
            .as_ref()
            .filter(|h| h.since.elapsed() >= long)
            .cloned()
    }
}

impl Held<'_> {
    /// Whether this was taken inside a batch on this thread.
    pub fn lent(&self) -> bool {
        matches!(self.how, How::Lent(_))
    }
}

impl std::ops::Deref for Held<'_> {
    type Target = Store;
    fn deref(&self) -> &Store {
        match &self.how {
            How::Guard(g) => g.as_ref(),
            How::Lent(s) => s.as_ref(),
        }
        .expect("held until dropped")
    }
}

impl std::ops::DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Store {
        match &mut self.how {
            How::Guard(g) => g.as_mut(),
            How::Lent(s) => s.as_mut(),
        }
        .expect("held until dropped")
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let key = self.lock.key();
        HELD.with(|h| h.borrow_mut().retain(|k| *k != key));
        let How::Lent(store) = &mut self.how else {
            // The guard drops after this, letting the next waiter in.
            self.lock.let_go();
            return;
        };
        let Some(store) = store.take() else {
            return;
        };
        // Back to the batch, unless it ended while this was out.
        let left = LENT.with(|l| {
            let mut l = l.borrow_mut();
            match l.iter_mut().find(|(k, _)| *k == key) {
                Some((_, slot)) => {
                    *slot = Some(store);
                    None
                }
                None => Some(store),
            }
        });
        if let Some(store) = left {
            self.lock.give_back(store);
        }
    }
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        let key = self.lock.key();
        let store = LENT.with(|l| {
            let mut l = l.borrow_mut();
            let at = l.iter().position(|(k, _)| *k == key)?;
            l.remove(at).1
        });
        if let Some(store) = store {
            if !store.conn().is_autocommit() {
                // A batch that never committed (it panicked) keeps nothing.
                let _ = store.conn().execute_batch("ROLLBACK");
            }
            self.lock.give_back(store);
        }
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

    #[test]
    fn a_lent_store_is_taken_again_on_its_thread_while_others_wait() {
        let lock = lock();
        std::thread::scope(|s| {
            let lent = lock.lend(Location::caller()).unwrap();
            for _ in 0..3 {
                let held = lock.take(Location::caller()).unwrap();
                assert!(held.lent());
            }
            let other = s.spawn(|| lock.take(Location::caller()).map(|h| h.lent()));
            std::thread::sleep(Duration::from_millis(30));
            assert!(!other.is_finished(), "another thread waits for the batch");
            assert!(lock.lend(Location::caller()).is_err(), "lent once");
            drop(lent);
            assert!(!other.join().unwrap().unwrap());
        });
        assert!(!lock.take(Location::caller()).unwrap().lent());
    }

    #[test]
    fn a_batch_dropped_with_its_transaction_open_rolls_it_back() {
        let lock = lock();
        let lent = lock.lend(Location::caller()).unwrap();
        {
            let held = lock.take(Location::caller()).unwrap();
            held.conn()
                .execute_batch("BEGIN; CREATE TABLE t (x INTEGER);")
                .unwrap();
        }
        drop(lent);
        let held = lock.take(Location::caller()).unwrap();
        assert!(held.conn().is_autocommit());
        assert!(held.conn().execute("INSERT INTO t VALUES (1)", []).is_err());
    }
}
