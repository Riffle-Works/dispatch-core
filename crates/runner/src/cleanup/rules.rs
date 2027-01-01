//! Deciding what happens to one worktree, from facts already gathered:
//! remove it, delete its build output, or keep it (and why). Takes values
//! and returns values; `scan` gathers the facts and `apply` acts.

use serde::Serialize;

use super::settings::{Cleanup, Settings};

/// A merged worktree no run owns is left this long after its last change,
/// so a session still in it (or a run just starting) keeps it.
pub const GRACE_MS: i64 = 60 * 60 * 1000;
/// Build output is deleted from a worktree idle this long.
pub const PRUNE_IDLE_MS: i64 = 24 * 60 * 60 * 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Who made a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// A run, in the core's own worktree folder.
    Run,
    /// Anyone else, in a registered project (`git worktree list`).
    Project,
}

/// Where the run that made a worktree stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunNow {
    /// Still going: never touched.
    Live,
    /// Resting (`ready`, `checks-failed`, `pr-open`) with its task open:
    /// kept, but its build output goes once idle.
    Idle,
    /// Landed, or its pull request closed.
    Ended,
    /// Failed or stopped, and its task is done or cancelled.
    TaskDone,
    /// Resting (`ready`, `checks-failed`, `pr-open`) and its task is done or
    /// cancelled: live unless its branch is merged and nothing is uncommitted.
    Resting,
    /// Failed or stopped, its task still open: kept, its build output goes.
    Over,
    /// No run knows this folder.
    Unknown,
}

/// Where a worktree's commits are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Commits {
    /// Its head is in the base branch, every commit is there by patch id
    /// (cherry-picked), or every file it changed reads the same there.
    Merged,
    /// Not merged, but every commit is on a remote.
    Pushed,
    /// Some commit is on no remote and not merged.
    Unpushed,
}

/// What is known about one worktree.
#[derive(Debug, Clone)]
pub struct Facts {
    pub origin: Origin,
    /// `Some` for a run's worktree.
    pub run: Option<RunNow>,
    /// `git worktree lock`ed.
    pub locked: bool,
    /// Tracked changes or untracked files (ignored ones do not count).
    pub dirty: bool,
    /// Work only a repository inside it holds, as the end of a sentence.
    pub nested: Option<String>,
    pub commits: Commits,
    /// Since the last change seen to it, in milliseconds.
    pub idle_ms: i64,
    /// It holds build output git ignores.
    pub has_build: bool,
}

/// What to do with one worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Remove the worktree (and its branch, when merged).
    Remove(String),
    /// Delete its build output only.
    Prune(String),
    /// Leave it. `flag` when it is kept for work that would be lost, which
    /// a person should look at.
    Keep { why: String, flag: bool },
}

fn keep(why: &str) -> Verdict {
    Verdict::Keep {
        why: why.to_owned(),
        flag: false,
    }
}

/// Why the worktree may go, by the settings, ignoring whether it is safe.
fn due(s: &Settings, f: &Facts) -> Option<String> {
    let idle_days = f.idle_ms / DAY_MS;
    let stale = s.cleanup == Cleanup::AfterDays && idle_days >= i64::from(s.after_days);
    let stale_why = || format!("idle {idle_days} days");
    match (f.origin, f.run) {
        (Origin::Run, Some(RunNow::Ended)) => Some("its run landed or closed".into()),
        (Origin::Run, Some(RunNow::TaskDone)) => Some("its task is done or cancelled".into()),
        (Origin::Run, Some(RunNow::Resting)) => {
            Some("its task is done and its branch is merged".into())
        }
        // A new run's worktree exists a moment before its run does.
        (Origin::Run, Some(RunNow::Unknown))
            if f.commits == Commits::Merged && f.idle_ms >= GRACE_MS =>
        {
            Some("no run knows it and it is merged".into())
        }
        (Origin::Project, _) if f.commits == Commits::Merged && f.idle_ms >= GRACE_MS => {
            Some("its branch is merged".into())
        }
        _ if stale => Some(stale_why()),
        _ => None,
    }
}

/// Why its build output may go: its run is over, or it has been idle.
fn prunable(s: &Settings, f: &Facts) -> Option<String> {
    if !s.prune_build_output || !f.has_build {
        return None;
    }
    if f.run == Some(RunNow::Over) {
        return Some("its run is over".into());
    }
    (f.idle_ms >= PRUNE_IDLE_MS).then(|| format!("idle {} hours", f.idle_ms / (60 * 60 * 1000)))
}

/// A run's worktree whose run landed or closed, or failed or stopped with
/// its task done or cancelled: nothing will commit to it again.
fn finished_run(f: &Facts) -> bool {
    f.origin == Origin::Run && matches!(f.run, Some(RunNow::Ended | RunNow::TaskDone))
}

/// Decide one worktree. `explicit` is a person's "Clean up now": it removes
/// what the rules allow even when `cleanup` is `never`.
pub fn decide(s: &Settings, f: &Facts, explicit: bool) -> Verdict {
    if f.run == Some(RunNow::Live) {
        return keep("its run is live");
    }
    if f.run == Some(RunNow::Idle) {
        return prunable(s, f).map_or_else(|| keep("its run is live"), Verdict::Prune);
    }
    if f.run == Some(RunNow::Resting) && f.dirty {
        return keep("its run is live (its task is done but it has uncommitted changes)");
    }
    if f.run == Some(RunNow::Resting) && f.commits != Commits::Merged {
        return keep("its run is live (its task is done but its branch is not merged)");
    }
    if f.locked {
        return keep("it is locked (`git worktree lock`)");
    }
    if f.origin == Origin::Project && !s.projects {
        return keep("project worktrees are not cleaned (`worktrees.projects` is off)");
    }
    let removing = s.cleanup != Cleanup::Never || explicit;
    if removing && let Some(why) = due(s, f) {
        let unsaved = if f.dirty {
            Some("it has uncommitted changes")
        } else {
            f.nested.as_deref()
        };
        if let Some(unsaved) = unsaved {
            // Its work is over, so its build output is only disk.
            if s.prune_build_output && f.has_build {
                return Verdict::Prune(format!("{why}, but {unsaved}: only its build output goes"));
            }
            return Verdict::Keep {
                why: format!("{why}, but {unsaved}"),
                flag: true,
            };
        }
        // A finished run's local commits stay on its branch, which is kept.
        if f.commits == Commits::Unpushed && finished_run(f) {
            return Verdict::Remove(format!("{why}; its branch keeps its commits"));
        }
        if f.commits == Commits::Unpushed {
            return Verdict::Keep {
                why: format!("{why}, but it has commits on no remote"),
                flag: true,
            };
        }
        return Verdict::Remove(why);
    }
    if let Some(why) = prunable(s, f) {
        return Verdict::Prune(why);
    }
    if f.dirty {
        return Verdict::Keep {
            why: "it has uncommitted changes".into(),
            flag: false,
        };
    }
    keep("nothing says it may go yet")
}
