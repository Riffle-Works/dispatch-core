//! The agent the last core's host left running. A core that starts again
//! stops it before resuming the run's session, so no two run; but the pid
//! it recorded may since belong to anything, even the person's own
//! session of the same program. A process is stopped only when all the
//! system shows of it proves it the run's agent, looked at twice, the
//! second time just before it is stopped. Anything less is left alone,
//! and the run is interrupted instead of resumed beside it.

use std::path::Path;

use terminals::platform::{self, Process};

use crate::recover::runs;

/// `ps` shows when a process started in whole seconds, counted back from
/// now; the spawn is recorded after the process started. A process that
/// started later than this after the record is not the one spawned.
const SLACK_MS: i64 = 2000;

/// What the core recorded as the host reported its agent spawned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spawned {
    pub pid: u32,
    /// The host that spawned it: the agent's parent while the host lives.
    pub parent: Option<u32>,
    /// When the core recorded the spawn.
    pub at_ms: Option<i64>,
    /// When the machine had started, as the core recorded the spawn.
    pub boot_s: Option<i64>,
}

/// What the recorded pid is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Left {
    /// Not the run's agent, for certain: no such process, another
    /// program, or the machine restarted since.
    Gone,
    /// The run's agent, proven.
    Agent,
    /// The run's program, not proven its agent, for this reason.
    Unsure(String),
}

/// What `seen` (the process at the recorded pid now, if any) is, for a
/// run whose agent runs `program` in `worktree` (canonical), on a machine
/// that started at `boot_now`.
pub fn judge(
    spawned: &Spawned,
    program: &str,
    worktree: &Path,
    boot_now: Option<i64>,
    seen: Option<&Process>,
) -> Left {
    let Some(seen) = seen else {
        return Left::Gone;
    };
    if !runs(&seen.command, program) {
        return Left::Gone;
    }
    let unsure = |why: &str| Left::Unsure(why.to_owned());
    match (spawned.boot_s, boot_now) {
        (Some(then), Some(now)) if then != now => return Left::Gone,
        (Some(_), Some(_)) => {}
        _ => return unsure("the machine's boot time could not be compared"),
    }
    let (Some(at_ms), Some(started_s)) = (spawned.at_ms, seen.started_s) else {
        return unsure("when it started could not be compared with its agent's spawn");
    };
    if started_s * 1000 > at_ms + SLACK_MS {
        return unsure("it started after its agent was spawned");
    }
    match seen.cwd.as_deref() {
        Some(cwd) if cwd == worktree => {}
        Some(_) => return unsure("it is not in its worktree"),
        None => return unsure("its working folder could not be seen"),
    }
    match (seen.parent, spawned.parent) {
        (Some(1), Some(_)) => Left::Agent,
        (Some(now), Some(host)) if now == host => Left::Agent,
        (Some(_), Some(_)) => unsure("its parent is neither its host nor the system"),
        _ => unsure("its parent could not be compared with its host"),
    }
}

/// Look at the recorded pid, and stop it only when it is proven the
/// run's agent twice, the second time just before stopping it.
pub fn stop_left(spawned: &Spawned, program: &str, worktree: &Path) -> Left {
    let worktree =
        terminals::platform::canonical(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    let look = || {
        judge(
            spawned,
            program,
            &worktree,
            platform::boot_s(),
            platform::process(spawned.pid).as_ref(),
        )
    };
    let first = look();
    if first != Left::Agent {
        return first;
    }
    let again = look();
    if again == Left::Agent {
        platform::kill_now(spawned.pid);
    }
    again
}
