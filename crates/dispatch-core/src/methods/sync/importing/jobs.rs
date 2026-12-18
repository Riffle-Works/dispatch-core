//! The imports this core knows of: at most one runs at a time, the rest
//! wait their turn, and each keeps its last status until the next import
//! of its project starts.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use super::progress::{Phase, Progress};

#[derive(Debug, Default)]
struct State {
    /// Each project's last import, and how many times it changed.
    by_project: BTreeMap<String, (Progress, u64)>,
    /// The project whose import runs now.
    running: Option<String>,
}

/// Every import's status, and the turn.
#[derive(Debug, Default)]
pub struct Imports {
    state: Mutex<State>,
    turn: Condvar,
}

/// An import of the project is already going, in this phase.
#[derive(Debug)]
pub struct Busy(pub Phase);

impl Imports {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Enter an import of `project`, queued. Refused while one of it is
    /// not over.
    pub fn start(self: &Arc<Self>, project: &str, now_ms: i64) -> Result<Ticket, Busy> {
        let mut state = self.lock();
        if let Some((p, _)) = state
            .by_project
            .get(project)
            .filter(|(p, _)| !p.phase.over())
        {
            return Err(Busy(p.phase));
        }
        let version = state.by_project.get(project).map_or(0, |(_, v)| v + 1);
        state.by_project.insert(
            project.to_owned(),
            (Progress::new(project, now_ms), version),
        );
        Ok(Ticket {
            imports: self.clone(),
            project: project.to_owned(),
            running: AtomicBool::new(false),
        })
    }

    /// The status of every import known, or only `project`'s.
    pub fn status(&self, project: Option<&str>) -> Vec<Progress> {
        self.lock()
            .by_project
            .values()
            .map(|(p, _)| p)
            .filter(|p| project.is_none_or(|id| p.project == id))
            .cloned()
            .collect()
    }

    /// Ask `project`'s import to stop. `None` when none is going.
    pub fn cancel(&self, project: &str, now_ms: i64) -> Option<Progress> {
        let mut state = self.lock();
        let (p, version) = state
            .by_project
            .get_mut(project)
            .filter(|(p, _)| !p.phase.over())?;
        p.cancelling = true;
        p.updated_at_ms = now_ms;
        *version += 1;
        let out = p.clone();
        drop(state);
        // A queued import may be waiting for its turn: let it see this.
        self.turn.notify_all();
        Some(out)
    }
}

/// One import's hold on its status and, once given, the turn. Dropping it
/// gives the turn to the next.
#[derive(Debug)]
pub struct Ticket {
    imports: Arc<Imports>,
    project: String,
    running: AtomicBool,
}

impl Ticket {
    /// Wait until no other import runs, then run. `false` when cancelled
    /// while waiting.
    pub fn wait_turn(&self) -> bool {
        let mut state = self.imports.lock();
        loop {
            if self.cancelled_in(&state) {
                return false;
            }
            if state.running.is_none() {
                state.running = Some(self.project.clone());
                self.running.store(true, Ordering::Relaxed);
                return true;
            }
            state = self
                .imports
                .turn
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn cancelled_in(&self, state: &State) -> bool {
        state
            .by_project
            .get(&self.project)
            .is_some_and(|(p, _)| p.cancelling)
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled_in(&self.imports.lock())
    }

    /// Change the status.
    pub fn update(&self, now_ms: i64, f: impl FnOnce(&mut Progress)) {
        let mut state = self.imports.lock();
        if let Some((p, version)) = state.by_project.get_mut(&self.project) {
            f(p);
            p.updated_at_ms = now_ms;
            *version += 1;
        }
    }

    /// The status as it stands, and how many times it has changed.
    pub fn now(&self) -> Option<(Progress, u64)> {
        self.imports.lock().by_project.get(&self.project).cloned()
    }

    /// End the import in `phase` (unless it already ended), keeping how
    /// far it got.
    pub fn finish(&self, phase: Phase, now_ms: i64) {
        self.update(now_ms, |p| {
            if !p.phase.over() {
                p.phase = phase;
                p.paused = None;
                p.finished_at_ms = Some(now_ms);
            }
        });
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        // Ended without saying how: an error returned early.
        self.finish(Phase::Failed, kernel::now_ms());
        let mut state = self.imports.lock();
        if self.running.load(Ordering::Relaxed) {
            state.running = None;
        }
        drop(state);
        self.imports.turn.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_import_runs_at_a_time_and_a_project_has_one_going() {
        let imports = Arc::new(Imports::default());
        let a = imports.start("a", 0).unwrap();
        assert!(imports.start("a", 1).is_err(), "a second of `a` is refused");
        let b = imports.start("b", 1).unwrap();
        assert!(a.wait_turn());
        std::thread::scope(|s| {
            let waiting = s.spawn(|| b.wait_turn());
            std::thread::sleep(std::time::Duration::from_millis(30));
            assert!(!waiting.is_finished(), "b waits while a runs");
            a.finish(Phase::Done, 5);
            drop(a);
            assert!(waiting.join().unwrap(), "b runs once a is over");
        });
        assert_eq!(imports.status(Some("a"))[0].phase, Phase::Done);
        assert!(
            imports.start("a", 6).is_ok(),
            "an ended import can start again"
        );
    }

    #[test]
    fn a_queued_import_cancelled_never_runs() {
        let imports = Arc::new(Imports::default());
        let a = imports.start("a", 0).unwrap();
        assert!(a.wait_turn());
        let b = imports.start("b", 0).unwrap();
        assert!(imports.cancel("b", 1).unwrap().cancelling);
        assert!(!b.wait_turn());
        assert!(imports.cancel("nothing", 1).is_none());
    }

    #[test]
    fn a_ticket_dropped_mid_import_reads_as_failed_and_keeps_its_count() {
        let imports = Arc::new(Imports::default());
        let a = imports.start("a", 0).unwrap();
        a.update(1, |p| {
            p.enter(Phase::Saving, Some(10), 1);
            p.done = 4;
        });
        let (_, before) = a.now().unwrap();
        drop(a);
        let p = &imports.status(Some("a"))[0];
        assert_eq!((p.phase, p.done, p.total), (Phase::Failed, 4, Some(10)));
        let again = imports.start("a", 2).unwrap();
        assert!(again.now().unwrap().1 > before, "a change is never missed");
    }
}
