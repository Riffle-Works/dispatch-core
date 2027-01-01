//! The line for check slots: who asked first is served first, over every
//! process that waits (`slot run`, each core's own checks). Without it a
//! freed slot went to whoever happened to look next, and a job could wait
//! for hours behind newer ones.
//!
//! A core waits once, for the oldest of its runs; a run behind it lines up
//! when its turn in the core comes.
//!
//! Each waiter keeps a file whose name says when it lined up. It touches it
//! every time it looks; one not touched lately is from a waiter that is
//! gone, and is passed over.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kernel::rpc::RpcError;

use crate::slots::{Slot, Slots};

/// A place not touched for this long is given up. Waiters look far more
/// often, a busy machine included.
const GONE: Duration = Duration::from_secs(15);

/// A place in the line, given up once dropped.
#[derive(Debug)]
pub struct Place {
    path: PathBuf,
}

impl Place {
    /// Say the waiter is still here, as every look does.
    fn keep(&self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.path, "here\n")
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Whether a place last touched at `touched` is given up at `now`. A clock
/// set back since counts as much as one that went on.
fn gone(touched: SystemTime, now: SystemTime) -> bool {
    now.duration_since(touched).unwrap_or_else(|e| e.duration()) > GONE
}

/// The number a new place gets: the time, or just past the `last` in line
/// when the clock was set back, so no one comes in before those waiting.
fn number(now: u128, last: Option<u128>) -> u128 {
    last.map_or(now, |l| now.max(l.saturating_add(1)))
}

/// The number in a place's file name.
fn number_of(path: &Path) -> Option<u128> {
    path.file_name()?.to_str()?.split('-').next()?.parse().ok()
}

impl Slots {
    fn line(&self) -> PathBuf {
        self.dir.join("line")
    }

    /// The places in the line.
    fn places(&self) -> std::io::Result<Vec<PathBuf>> {
        Ok(std::fs::read_dir(self.line())?
            .flatten()
            .map(|e| e.path())
            .collect())
    }

    /// Take a place at the end of the line.
    fn line_up(&self) -> std::io::Result<Place> {
        let dir = self.line();
        std::fs::create_dir_all(&dir)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let last = self.places()?.iter().filter_map(|p| number_of(p)).max();
        let place = Place {
            path: dir.join(format!(
                "{:030}-{}",
                number(now, last),
                kernel::random_hex(4)
            )),
        };
        place.keep()?;
        Ok(place)
    }

    /// Hold `place` while there is no use in looking for a slot, taking one
    /// at the end of the line first when there is none.
    pub fn wait_in_line(&self, place: &mut Option<Place>) {
        match place {
            Some(p) => {
                let _ = p.keep();
            }
            None => *place = self.line_up().ok(),
        }
    }

    /// A free slot, when `place` is the first in the line; `None` while
    /// another is before it or every slot is held. The line only orders who
    /// waits: where it cannot be kept (a full disk), any free slot will do.
    pub fn take_in_line(&self, place: &mut Option<Place>) -> Result<Option<Slot>, RpcError> {
        self.wait_in_line(place);
        match place {
            Some(p) if !self.is_first(p).unwrap_or(true) => Ok(None),
            _ => self.try_take(),
        }
    }

    fn is_first(&self, place: &Place) -> std::io::Result<bool> {
        let now = SystemTime::now();
        for other in self.places()? {
            if other.file_name() >= place.path.file_name() {
                continue;
            }
            // One that left since it was listed is not before anyone.
            let Ok(touched) = std::fs::metadata(&other).and_then(|m| m.modified()) else {
                continue;
            };
            if !gone(touched, now) {
                return Ok(false);
            }
            let _ = std::fs::remove_file(&other);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(dir: &std::path::Path) -> Slots {
        Slots {
            dir: dir.join("slots"),
            count: 1,
        }
    }

    #[test]
    fn a_free_slot_goes_to_who_lined_up_first_whoever_looks_first() {
        let tmp = tempfile::tempdir().unwrap();
        let slots = slots(tmp.path());
        let mut first = Some(slots.line_up().unwrap());
        let mut second = Some(slots.line_up().unwrap());
        assert!(
            slots.take_in_line(&mut second).unwrap().is_none(),
            "one is before it"
        );
        let held = slots.take_in_line(&mut first).unwrap();
        assert!(held.is_some());
        drop(first);
        assert!(
            slots.take_in_line(&mut second).unwrap().is_none(),
            "the slot is held"
        );
        drop(held);
        // A child another test forks right now keeps the lock until it execs.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while slots.take_in_line(&mut second).unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "its turn");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_waiter_that_is_gone_holds_no_one_up_and_one_back_has_its_place() {
        let tmp = tempfile::tempdir().unwrap();
        let slots = slots(tmp.path());
        let first = slots.line_up().unwrap();
        let second = slots.line_up().unwrap();
        let old = SystemTime::now() - GONE - Duration::from_secs(1);
        std::fs::File::options()
            .write(true)
            .open(&first.path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(slots.is_first(&second).unwrap(), "the first is gone");
        first.keep().unwrap();
        assert!(!slots.is_first(&second).unwrap(), "it was only slow");
        assert!(slots.is_first(&first).unwrap());
    }

    #[test]
    fn a_place_is_given_up_by_time_alone_either_way_the_clock_went() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        assert!(!gone(now, now));
        assert!(!gone(now - GONE, now));
        assert!(gone(now - GONE - Duration::from_secs(1), now));
        assert!(gone(now + GONE + Duration::from_secs(1), now));
    }

    #[test]
    fn a_new_place_is_last_also_when_the_clock_was_set_back() {
        assert_eq!(number(100, None), 100);
        assert_eq!(number(100, Some(40)), 100);
        assert_eq!(number(100, Some(900)), 901);
        assert_eq!(number_of(Path::new("/l/000900-ab12")), Some(900));
    }

    #[test]
    fn a_line_that_cannot_be_kept_still_lets_a_free_slot_be_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let slots = slots(tmp.path());
        std::fs::create_dir_all(&slots.dir).unwrap();
        std::fs::write(slots.line(), "not a folder").unwrap();
        assert!(slots.take_in_line(&mut None).unwrap().is_some());
    }
}
