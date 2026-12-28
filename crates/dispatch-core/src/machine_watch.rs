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
use runner::pressure::{Sample, Thresholds, Verdict, judge, swap_rate};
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
    /// Log every sample and its verdict (`DISPATCH_MACHINE_WATCH=debug`).
    pub debug: bool,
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

/// The samples of `window` within [`WINDOW_MS`] of `now_ms`, oldest first.
fn earlier(window: &VecDeque<Sample>, now_ms: i64) -> Vec<Sample> {
    window
        .iter()
        .filter(|s| now_ms - s.at_ms <= WINDOW_MS)
        .cloned()
        .collect()
}

/// Whether `DISPATCH_MACHINE_WATCH` leaves the watch on.
pub fn on(raw: Option<&str>) -> bool {
    !matches!(raw.map(str::trim), Some("off" | "0" | "false"))
}

/// Whether `DISPATCH_MACHINE_WATCH=debug` asks for every sample in the log.
pub fn debug(raw: Option<&str>) -> bool {
    raw.map(str::trim) == Some("debug")
}

/// One sample's raw readings and the verdict on them, for the log.
pub fn debug_line(s: &Sample, swap_rate: Option<u64>, v: &Verdict) -> String {
    fn or_none<T: std::fmt::Display>(v: Option<T>) -> String {
        v.map_or_else(|| "-".to_owned(), |v| v.to_string())
    }
    let memory = s.memory.map_or("-", |m| match m {
        runner::pressure::Memory::Normal => "normal",
        runner::pressure::Memory::Warn => "warn",
        runner::pressure::Memory::Critical => "critical",
    });
    format!(
        "machine watch: memory={memory} swap_mb={} swap_mb_per_min={} load1={} cpus={} \
         disk_free_mb={} -> {}",
        or_none(s.swap_used_mb),
        or_none(swap_rate),
        or_none(s.load1),
        s.cpus,
        or_none(s.disk_free_mb),
        v.why.as_deref().unwrap_or("calm"),
    )
}

impl Watch {
    pub fn new(slots: Slots, disk: PathBuf) -> Arc<Watch> {
        Arc::new(Watch {
            slots,
            disk,
            debug: debug(std::env::var("DISPATCH_MACHINE_WATCH").ok().as_deref()),
            seen: Mutex::default(),
        })
    }

    /// Judge `sample` against `pace` and keep it; the verdict, and whether it
    /// turned busy or calm (the first look counts).
    pub fn observe(&self, sample: Sample, pace: &Thresholds) -> (Verdict, bool) {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let was = seen.verdict.clone();
        let was_busy = was.as_ref().is_some_and(|v| v.busy);
        let earlier = earlier(&seen.window, sample.at_ms);
        let verdict = judge(was_busy, &earlier, &sample, pace);
        if self.debug {
            let rate = swap_rate(&earlier, &sample);
            eprintln!("{}", debug_line(&sample, rate, &verdict));
        }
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

    /// Tell subscribers how the machine is doing now.
    fn announce(&self, kernel: &Kernel) {
        // Read first: the store's lock is not reentrant, so a read inside
        // the write is refused.
        let status = self.status(kernel);
        if let Err(e) = kernel.write(|t| t.emit("machine.status", &status)) {
            eprintln!("machine watch: say its status: {}", e.message);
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
            w.announce(&k);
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
        let critical = || sample(0, Memory::Critical);
        assert!(watch.observe_default(critical()).0.busy);
        let off = Thresholds {
            on: false,
            ..Thresholds::default()
        };
        let (v, changed) = watch.observe(critical(), &off);
        assert!(!v.busy && changed);
        assert!(
            watch
                .observe_default(sample(5_000, Memory::Critical))
                .0
                .busy
        );
    }

    #[test]
    fn the_event_carries_the_thresholds_a_person_set() {
        let info = kernel::CoreInfo {
            name: "test".into(),
            version: "0".into(),
            session: "test".into(),
        };
        let kernel = Kernel::in_memory(
            info,
            crate::methods::table(),
            kernel::events::EventConfig::default(),
        )
        .unwrap();
        let off = Thresholds {
            on: false,
            ..Thresholds::default()
        };
        kernel
            .write(|w| runner::pace::write(w.conn(), &off))
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let watch = Watch::new(
            Slots {
                dir: tmp.path().into(),
                count: 1,
            },
            tmp.path().into(),
        );
        watch.observe(sample(0, Memory::Normal), &off);

        let mut sub = kernel.subscribe().unwrap();
        watch.announce(&kernel);
        let event = sub.rx.try_recv().unwrap();
        assert_eq!(event.kind, "machine.status");
        assert_eq!(event.data["pace"]["on"], false);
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
        assert!(
            !watch.observe_default(sample(7_000, Memory::Warn)).0.busy,
            "high pressure alone is how macOS rests"
        );
        let (v, changed) = watch.observe_default(sample(10_000, Memory::Critical));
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
        let kept: Vec<i64> = earlier(&window, 80_000).iter().map(|s| s.at_ms).collect();
        assert_eq!(kept, [30_000, 70_000]);
    }

    #[test]
    fn debug_logs_each_samples_raw_values_and_the_reason() {
        assert!(debug(Some("debug")) && on(Some("debug")));
        assert!(!debug(None) && !debug(Some("on")));
        let s = Sample {
            at_ms: 0,
            memory: Some(Memory::Warn),
            swap_used_mb: Some(11_660),
            load1: Some(9.68),
            cpus: 16,
            disk_free_mb: None,
        };
        let v = Verdict {
            busy: true,
            why: Some("swap grew 300 MB a minute".into()),
        };
        assert_eq!(
            debug_line(&s, Some(300), &v),
            "machine watch: memory=warn swap_mb=11660 swap_mb_per_min=300 load1=9.68 \
             cpus=16 disk_free_mb=- -> swap grew 300 MB a minute"
        );
        let calm = Verdict {
            busy: false,
            why: None,
        };
        assert!(
            debug_line(&s, None, &calm)
                .ends_with("swap_mb_per_min=- load1=9.68 cpus=16 disk_free_mb=- -> calm")
        );
    }

    #[test]
    fn the_watch_is_on_unless_turned_off() {
        assert!(on(None));
        assert!(on(Some("on")));
        assert!(!on(Some("off")));
        assert!(!on(Some("0")));
    }
}
