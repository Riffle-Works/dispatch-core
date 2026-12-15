//! The core's watch on this machine: a sample every few seconds, judged by
//! `runner::pressure` against the thresholds `machine.pace` keeps, read
//! again for each sample so a change applies without a restart. While busy it keeps the check slots' busy mark fresh,
//! which holds new run starts, check-slot grants and `slot run`; it clears
//! the mark once calm. Nothing running is stopped.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use kernel::Kernel;
use runner::pressure::{Sample, Thresholds, Verdict, judge};
use runner::slots::Slots;
use schemars::JsonSchema;
use serde::Serialize;

/// How often the machine is looked at.
const EVERY: Duration = Duration::from_secs(5);
/// How far back swap growth is measured.
const WINDOW_MS: i64 = 60_000;

/// What the watch saw last.
#[derive(Debug, Default)]
struct Seen {
    verdict: Option<Verdict>,
    since_ms: Option<i64>,
    window: VecDeque<Sample>,
}

/// The watch on this machine, and what it saw last.
#[derive(Debug)]
pub struct Watch {
    pub slots: Slots,
    /// A folder on the worktrees' volume, for free disk.
    pub disk: PathBuf,
    seen: Mutex<Seen>,
}

/// How this machine is doing, as `machine.status` and its event say.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MachineStatus {
    /// Whether new run starts and checks wait for the machine.
    pub busy: bool,
    /// Why it is busy, in a few words.
    pub why: Option<String>,
    /// Runs waiting on it now.
    pub waiting: usize,
    /// Whether this core watches the machine (`DISPATCH_MACHINE_WATCH=off`
    /// stops it; another core of this home may still mark it busy).
    pub watching: bool,
    /// When this core last saw it turn busy or calm.
    pub since_ms: Option<i64>,
    /// This core's last look at the machine.
    pub sample: Option<Sample>,
    /// The thresholds in force (`machine.pace`).
    pub pace: Thresholds,
}

/// The oldest sample of `window` within [`WINDOW_MS`] of `now_ms`.
fn earlier(window: &VecDeque<Sample>, now_ms: i64) -> Option<&Sample> {
    window.iter().find(|s| now_ms - s.at_ms <= WINDOW_MS)
}

/// Whether `DISPATCH_MACHINE_WATCH` leaves the watch on.
pub fn on(raw: Option<&str>) -> bool {
    !matches!(raw.map(str::trim), Some("off" | "0" | "false"))
}

impl Watch {
    pub fn new(slots: Slots, disk: PathBuf) -> Arc<Watch> {
        Arc::new(Watch {
            slots,
            disk,
            seen: Mutex::default(),
        })
    }

    /// Judge `sample` against `pace` and keep it; the verdict, and whether it
    /// turned busy or calm (the first look counts).
    pub fn observe(&self, sample: Sample, pace: &Thresholds) -> (Verdict, bool) {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let was = seen.verdict.clone();
        let was_busy = was.as_ref().is_some_and(|v| v.busy);
        let verdict = judge(was_busy, earlier(&seen.window, sample.at_ms), &sample, pace);
        let turned = was.as_ref().map(|v| v.busy) != Some(verdict.busy);
        if turned {
            seen.since_ms = Some(sample.at_ms);
        }
        seen.window.retain(|s| sample.at_ms - s.at_ms <= WINDOW_MS);
        seen.window.push_back(sample);
        seen.verdict = Some(verdict.clone());
        (verdict, turned)
    }

    /// The machine's status now: busy as the check slots' mark says (any core
    /// of the home may have set it), with this core's last look.
    pub fn status(&self, kernel: &Kernel) -> MachineStatus {
        let why = self.slots.busy(kernel::now_ms());
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let waiting = kernel.read(runner::store::list).map_or(0, |runs| {
            runs.iter()
                .filter(|r| {
                    r.reason
                        .as_deref()
                        .is_some_and(|w| w.starts_with(runner::slots::MACHINE_BUSY))
                })
                .count()
        });
        MachineStatus {
            busy: why.is_some(),
            why,
            waiting,
            watching: seen.verdict.is_some(),
            since_ms: seen.since_ms,
            sample: seen.window.back().cloned(),
            pace: kernel.read(runner::pace::read).unwrap_or_default(),
        }
    }

    /// Look at the machine every few seconds while the core runs.
    pub fn start(self: &Arc<Self>, kernel: &Arc<Kernel>, runner: Arc<runner::Runner>) {
        if !on(std::env::var("DISPATCH_MACHINE_WATCH").ok().as_deref()) {
            return;
        }
        let (watch, kernel) = (Arc::downgrade(self), Arc::downgrade(kernel));
        std::thread::spawn(move || look(&watch, &kernel, &runner));
    }
}

fn look(watch: &Weak<Watch>, kernel: &Weak<Kernel>, runner: &runner::Runner) {
    while let (Some(w), Some(k)) = (watch.upgrade(), kernel.upgrade()) {
        let pace = k.read(runner::pace::read).unwrap_or_else(|e| {
            eprintln!("machine watch: read the pace: {}", e.message);
            Thresholds::default()
        });
        let (verdict, changed) = w.observe(crate::platform::sample(&w.disk), &pace);
        let marked = match &verdict.why {
            Some(why) => w.slots.mark_busy(why, kernel::now_ms()),
            None => w.slots.clear_busy(),
        };
        if let Err(e) = marked {
            eprintln!("machine watch: {}", e.message);
        }
        if changed {
            let _ = k.write(|t| t.emit("machine.status", &w.status(&k)).map(|_| ()));
            // Calm again: what waits goes on at once.
            runner.poke();
        }
        drop((w, k));
        std::thread::sleep(EVERY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runner::pressure::Memory;

    fn sample(at_ms: i64, memory: Memory) -> Sample {
        Sample {
            at_ms,
            memory: Some(memory),
            cpus: 8,
            ..Sample::default()
        }
    }

    impl Watch {
        fn observe_default(&self, s: Sample) -> (Verdict, bool) {
            self.observe(s, &Thresholds::default())
        }
    }

    #[test]
    fn a_changed_pace_applies_on_the_next_sample() {
        let tmp = tempfile::tempdir().unwrap();
        let watch = Watch::new(
            Slots {
                dir: tmp.path().into(),
                count: 1,
            },
            tmp.path().into(),
        );
        let warn = || sample(0, Memory::Warn);
        assert!(watch.observe_default(warn()).0.busy);
        let critical_only = Thresholds {
            memory: Memory::Critical,
            ..Thresholds::default()
        };
        let (v, changed) = watch.observe(warn(), &critical_only);
        assert!(!v.busy && changed);
        let off = Thresholds {
            on: false,
            ..Thresholds::default()
        };
        assert!(!watch.observe(sample(5_000, Memory::Critical), &off).0.busy);
    }

    #[test]
    fn turning_busy_or_calm_is_a_change_and_staying_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        let watch = Watch::new(
            Slots {
                dir: tmp.path().into(),
                count: 1,
            },
            tmp.path().into(),
        );
        assert!(
            watch.observe_default(sample(0, Memory::Normal)).1,
            "first look"
        );
        assert!(!watch.observe_default(sample(5_000, Memory::Normal)).1);
        let (v, changed) = watch.observe_default(sample(10_000, Memory::Warn));
        assert!(v.busy && changed);
        assert!(
            !watch.observe_default(sample(15_000, Memory::Critical)).1,
            "still busy"
        );
        let (v, changed) = watch.observe_default(sample(25_000, Memory::Normal));
        assert!(!v.busy && changed);
    }

    #[test]
    fn swap_growth_is_measured_over_the_last_minute() {
        let at = |ms: i64| Sample {
            at_ms: ms,
            ..Sample::default()
        };
        let window: VecDeque<Sample> = [at(0), at(30_000), at(70_000)].into();
        assert_eq!(earlier(&window, 80_000).map(|s| s.at_ms), Some(30_000));
    }

    #[test]
    fn the_watch_is_on_unless_turned_off() {
        assert!(on(None));
        assert!(on(Some("on")));
        assert!(!on(Some("off")));
        assert!(!on(Some("0")));
    }
}
