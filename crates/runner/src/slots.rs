//! Check slots: how many runs' checks may build at once on this machine.
//! Each slot is a lock file under one folder that every core of the home
//! shares; a check takes a free one or waits. The lock goes with the
//! process, so a core that dies frees its slot.
//!
//! While the machine is busy a core keeps a fresh `busy` mark there: no
//! slot is granted and no run starts until it clears or goes stale.

use std::fs::{File, OpenOptions};
use std::path::PathBuf;

use kernel::rpc::RpcError;
use serde::{Deserialize, Serialize};

/// Slots when nothing sets a number: one, so two checks never build at once.
pub const DEFAULT_SLOTS: usize = 1;
/// Why a run's checks have not started yet.
pub const WAITING: &str = "waiting for a check slot";

/// What a run waiting on the busy machine says, before why.
pub const MACHINE_BUSY: &str = "waiting: the machine is busy";
/// A mark older than this is from a core that stopped looking.
pub const BUSY_FRESH_MS: i64 = 30_000;
const BUSY_FILE: &str = "busy";

/// The busy mark: why, and when a core last saw it so.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mark {
    why: String,
    at_ms: i64,
}

/// The reason a run gives while it waits on the busy machine.
pub fn busy_reason(why: &str) -> String {
    format!("{MACHINE_BUSY} ({why})")
}

/// Whether `reason` says a run waits for room: a check slot or the machine.
pub fn is_waiting(reason: Option<&str>) -> bool {
    reason.is_some_and(|r| r == WAITING || r.starts_with(MACHINE_BUSY))
}

/// Why the machine is busy, when the mark `text` is fresh at `now_ms`.
pub fn fresh(text: &str, now_ms: i64) -> Option<String> {
    let mark: Mark = serde_json::from_str(text).ok()?;
    (now_ms - mark.at_ms < BUSY_FRESH_MS).then_some(mark.why)
}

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

    /// Why the machine is busy, while a core says so.
    pub fn busy(&self, now_ms: i64) -> Option<String> {
        let text = std::fs::read_to_string(self.dir.join(BUSY_FILE)).ok()?;
        fresh(&text, now_ms)
    }

    /// Say the machine is busy, and why, as of `now_ms`.
    pub fn mark_busy(&self, why: &str, now_ms: i64) -> Result<(), RpcError> {
        let io = |e: std::io::Error| RpcError::internal(format!("mark the machine busy: {e}"));
        std::fs::create_dir_all(&self.dir).map_err(io)?;
        let mark = serde_json::to_string(&Mark {
            why: why.to_owned(),
            at_ms: now_ms,
        })
        .map_err(|e| RpcError::internal(e.to_string()))?;
        // Written whole, then moved in, so a reader never sees half a mark.
        let tmp = self.dir.join(format!("{BUSY_FILE}.{}", std::process::id()));
        std::fs::write(&tmp, mark).map_err(io)?;
        std::fs::rename(&tmp, self.dir.join(BUSY_FILE)).map_err(io)
    }

    /// The machine has room again.
    pub fn clear_busy(&self) -> Result<(), RpcError> {
        match std::fs::remove_file(self.dir.join(BUSY_FILE)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(RpcError::internal(format!(
                "clear the machine's busy mark: {e}"
            ))),
            _ => Ok(()),
        }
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
        // A child another test forks right now keeps the lock until it execs.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut freed = slots.try_take().unwrap();
        while freed.is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
            freed = slots.try_take().unwrap();
        }
        assert!(freed.is_some(), "one freed");
    }

    #[test]
    fn a_busy_mark_holds_until_cleared_or_stale() {
        let tmp = tempfile::tempdir().unwrap();
        let slots = Slots {
            dir: tmp.path().join("slots"),
            count: 1,
        };
        assert_eq!(slots.busy(1_000), None);
        slots.mark_busy("memory pressure is high", 1_000).unwrap();
        assert_eq!(
            slots.busy(1_000).as_deref(),
            Some("memory pressure is high")
        );
        assert_eq!(slots.busy(1_000 + BUSY_FRESH_MS), None, "stale");
        slots.clear_busy().unwrap();
        slots.clear_busy().unwrap();
        assert_eq!(slots.busy(1_000), None);
        assert_eq!(fresh("not a mark", 0), None);
    }

    #[test]
    fn waiting_for_a_slot_or_the_machine_is_waiting() {
        assert!(is_waiting(Some(WAITING)));
        assert!(is_waiting(Some(&busy_reason("CPU load 30 on 16 cores"))));
        assert!(!is_waiting(Some("check `check` failed")));
        assert!(!is_waiting(None));
    }

    #[test]
    fn the_count_is_a_whole_number_of_at_least_one() {
        assert_eq!(count(None), 1);
        assert_eq!(count(Some("3")), 3);
        assert_eq!(count(Some("0")), 1);
        assert_eq!(count(Some("two")), 1);
    }
}
