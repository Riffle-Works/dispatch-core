//! Whether the machine is under real pressure: memory, CPU load, swap
//! growth and free disk. Deciding only: `judge` takes samples and returns a
//! verdict; the core's sampler does the reading and acts on it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How hard the OS says memory is pressed.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Memory {
    Normal,
    Warn,
    Critical,
}

/// One look at the machine. A reading the OS did not give is `None` and
/// never makes the machine busy.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub at_ms: i64,
    pub memory: Option<Memory>,
    /// Swap in use, in MiB.
    pub swap_used_mb: Option<u64>,
    /// The one-minute load average.
    pub load1: Option<f64>,
    pub cpus: u32,
    /// Free space on the worktrees' volume, in MiB.
    pub disk_free_mb: Option<u64>,
}

/// Where busy starts, and the lower marks it must fall under to end, so the
/// verdict does not flap around one line. `machine.pace` keeps them in the
/// core's database; these defaults hold until someone changes them.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Thresholds {
    /// Whether the machine is judged at all; off, it is never busy.
    pub on: bool,
    /// The memory pressure that counts as busy: `warn` (and critical) or only
    /// `critical`.
    pub memory: Memory,
    /// Load average per core.
    pub load_busy: f64,
    pub load_calm: f64,
    /// Swap growth, in MiB per minute.
    pub swap_busy_mb_per_min: u64,
    pub swap_calm_mb_per_min: u64,
    /// Free disk, in MiB.
    pub disk_busy_mb: u64,
    pub disk_calm_mb: u64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            on: true,
            memory: Memory::Warn,
            load_busy: 1.5,
            load_calm: 1.0,
            swap_busy_mb_per_min: 256,
            swap_calm_mb_per_min: 64,
            disk_busy_mb: 5 * 1024,
            disk_calm_mb: 8 * 1024,
        }
    }
}

/// The verdict on a sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub busy: bool,
    /// Why, in a few words, when busy.
    pub why: Option<String>,
}

/// Judge `now` against `earlier` (about a minute before, for swap growth),
/// given whether the machine was busy at the last look.
pub fn judge(was_busy: bool, earlier: Option<&Sample>, now: &Sample, t: &Thresholds) -> Verdict {
    let mut why = Vec::new();
    if !t.on {
        return Verdict {
            busy: false,
            why: None,
        };
    }
    // The OS's own level already has its hysteresis.
    match now.memory {
        Some(m) if m < t.memory || m == Memory::Normal => {}
        Some(Memory::Critical) => why.push("memory pressure is critical".to_owned()),
        Some(_) => why.push("memory pressure is high".to_owned()),
        None => {}
    }
    if let Some(grew) = swap_growth(
        earlier,
        now,
        pick(was_busy, t.swap_calm_mb_per_min, t.swap_busy_mb_per_min),
    ) {
        why.push(format!("swap grew {grew} MB"));
    }
    if let Some(load) = now.load1
        && now.cpus > 0
        && load / f64::from(now.cpus) >= pick(was_busy, t.load_calm, t.load_busy)
    {
        why.push(format!("CPU load {load:.0} on {} cores", now.cpus));
    }
    if let Some(free) = now.disk_free_mb
        && free < pick(was_busy, t.disk_calm_mb, t.disk_busy_mb)
    {
        why.push(format!(
            "{}.{} GB free on disk",
            free / 1024,
            free % 1024 * 10 / 1024
        ));
    }
    Verdict {
        busy: !why.is_empty(),
        why: (!why.is_empty()).then(|| why.join("; ")),
    }
}

/// The calm mark while busy, else the busy one.
fn pick<T>(was_busy: bool, calm: T, busy: T) -> T {
    if was_busy { calm } else { busy }
}

/// How much swap grew since `earlier`, when at least `line` MiB a minute.
fn swap_growth(earlier: Option<&Sample>, now: &Sample, line: u64) -> Option<u64> {
    let earlier = earlier?;
    let grew = now.swap_used_mb?.saturating_sub(earlier.swap_used_mb?);
    let ms = u64::try_from(now.at_ms - earlier.at_ms)
        .ok()
        .filter(|ms| *ms > 0)?;
    (grew > 0 && grew * 60_000 >= line * ms).then_some(grew)
}

/// The memory level macOS's `kern.memorystatus_vm_pressure_level` names.
pub fn memory_from_macos(level: u32) -> Option<Memory> {
    match level {
        1 => Some(Memory::Normal),
        2 => Some(Memory::Warn),
        4 => Some(Memory::Critical),
        _ => None,
    }
}

/// The memory level Linux's `/proc/pressure/memory` shows: the share of the
/// last ten seconds some task stalled on memory.
pub fn memory_from_psi(text: &str) -> Option<Memory> {
    let some = text.lines().find(|l| l.starts_with("some "))?;
    let avg10: f64 = some
        .split_whitespace()
        .find_map(|w| w.strip_prefix("avg10="))?
        .parse()
        .ok()?;
    Some(if avg10 >= 40.0 {
        Memory::Critical
    } else if avg10 >= 10.0 {
        Memory::Warn
    } else {
        Memory::Normal
    })
}

/// What `sysctl -n kern.memorystatus_vm_pressure_level vm.swapusage
/// vm.loadavg` prints, one line each: memory, swap used and load.
pub fn parse_macos(text: &str) -> (Option<Memory>, Option<u64>, Option<f64>) {
    let mut lines = text.lines();
    let memory = lines
        .next()
        .and_then(|l| l.trim().parse().ok())
        .and_then(memory_from_macos);
    let swap = lines.next().and_then(|l| {
        let used = l.split("used = ").nth(1)?.split_whitespace().next()?;
        used.trim_end_matches('M').split('.').next()?.parse().ok()
    });
    let load = lines.next().and_then(|l| {
        l.trim_start_matches(['{', ' '])
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    });
    (memory, swap, load)
}

/// The one-minute load in Linux's `/proc/loadavg`.
pub fn load_from_proc(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

/// Swap in use, in MiB, from Linux's `/proc/meminfo`.
pub fn swap_from_meminfo(text: &str) -> Option<u64> {
    let kb = |key: &str| -> Option<u64> {
        let line = text.lines().find(|l| l.starts_with(key))?;
        line.split_whitespace().nth(1)?.parse().ok()
    };
    Some(kb("SwapTotal:")?.saturating_sub(kb("SwapFree:")?) / 1024)
}
