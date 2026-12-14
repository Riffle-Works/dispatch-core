//! Check slots: how many runs' checks may build at once on this machine.
//! Each slot is a lock file under one folder that every core of the home
//! shares; a check takes a free one or waits. The lock goes with the
//! process, so a core that dies frees its slot.

use std::fs::{File, OpenOptions};
use std::path::PathBuf;

use kernel::rpc::RpcError;

/// Slots when nothing sets a number: one, so two checks never build at once.
pub const DEFAULT_SLOTS: usize = 1;
/// Why a run's checks have not started yet.
pub const WAITING: &str = "waiting for a check slot";

/// The machine's check slots.
#[derive(Debug, Clone)]
pub struct Slots {
    pub dir: PathBuf,
    pub count: usize,
}

/// A slot held: free again once dropped.
#[derive(Debug)]
pub struct Slot {
    _file: File,
    pub n: usize,
}

/// The number of slots `raw` asks for: a whole number of at least 1, else
/// the default.
pub fn count(raw: Option<&str>) -> usize {
    raw.and_then(|r| r.trim().parse().ok())
        .filter(|n| *n >= 1)
        .unwrap_or(DEFAULT_SLOTS)
}

impl Slots {
    /// A free slot, or `None` when every one is held.
    pub fn try_take(&self) -> Result<Option<Slot>, RpcError> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| RpcError::internal(format!("create {}: {e}", self.dir.display())))?;
        for n in 0..self.count {
            let path = self.dir.join(format!("{n}.lock"));
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
                .map_err(|e| RpcError::internal(format!("open {}: {e}", path.display())))?;
            if file.try_lock().is_ok() {
                return Ok(Some(Slot { _file: file, n }));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_is_held_until_dropped_and_the_count_bounds_them() {
        let tmp = tempfile::tempdir().unwrap();
        let slots = Slots {
            dir: tmp.path().join("slots"),
            count: 2,
        };
        let a = slots.try_take().unwrap().unwrap();
        let b = slots.try_take().unwrap().unwrap();
        assert_ne!(a.n, b.n);
        assert!(slots.try_take().unwrap().is_none(), "both held");
        drop(a);
        assert!(slots.try_take().unwrap().is_some(), "one freed");
    }

    #[test]
    fn the_count_is_a_whole_number_of_at_least_one() {
        assert_eq!(count(None), 1);
        assert_eq!(count(Some("3")), 3);
        assert_eq!(count(Some("0")), 1);
        assert_eq!(count(Some("two")), 1);
    }
}
