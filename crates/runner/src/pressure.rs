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
    /// The memory pressure that counts as busy: `warn` (critical, or high
    /// while swap also grows past the calm mark) or only `critical`. macOS
    /// says `warn` at rest with compressed memory, so `warn` alone never
    /// counts.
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

/// How long the swap readings must cover before growth is judged: right
/// after the core starts there is no trend yet.
pub const SWAP_SPAN_MS: i64 = 45_000;
/// The longest gap between two readings that still counts as one trend; a
/// longer one is a sleep, or a stalled core.
pub const SWAP_GAP_MS: i64 = 20_000;

/// Judge `now` against the `earlier` samples of the last minute (oldest
/// first, for swap growth), given whether the machine was busy at the last
/// look.
pub fn judge(was_busy: bool, earlier: &[Sample], now: &Sample, t: &Thresholds) -> Verdict {
    let mut why = Vec::new();
    if !t.on {
        return Verdict {
            busy: false,
            why: None,
        };
    }
    let swap = swap_rate(earlier, now).unwrap_or(0);
    let swap_line = pick(was_busy, t.swap_calm_mb_per_min, t.swap_busy_mb_per_min);
    let swap_busy = swap > 0 && swap >= swap_line;
    // The OS's own level already has its hysteresis. High pressure alone is
    // how macOS rests, so it counts only while swap grows too.
    match now.memory {
        Some(Memory::Critical) => why.push("memory pressure is critical".to_owned()),
        Some(Memory::Warn)
            if t.memory == Memory::Warn
                && !swap_busy
                && swap > 0
                && swap >= t.swap_calm_mb_per_min =>
        {
            why.push("memory pressure is high and swap grows".to_owned());
        }
        _ => {}
    }
    if swap_busy {
        why.push(format!("swap grew {swap} MB a minute"));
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

/// How fast swap grows, in MiB a minute, judged only on a trend: readings
/// that cover [`SWAP_SPAN_MS`] with no gap over [`SWAP_GAP_MS`]. macOS adds
/// and drops whole swap files, so one reading to the next swings by a
/// gigabyte either way at rest; growth counts only when every reading of
/// the last third sits above every reading of the first, and is measured
/// between the two.
pub fn swap_rate(earlier: &[Sample], now: &Sample) -> Option<u64> {
    now.swap_used_mb?;
    let pts: Vec<(i64, u64)> = earlier
        .iter()
        .chain(std::iter::once(now))
        .filter_map(|s| Some((s.at_ms, s.swap_used_mb?)))
        .collect();
    if pts
        .windows(2)
        .any(|w| !(1..=SWAP_GAP_MS).contains(&(w[1].0 - w[0].0)))
    {
        return None;
    }
    let (first, last) = (pts.first()?.0, now.at_ms);
    if last - first < SWAP_SPAN_MS {
        return None;
    }
    let third = (last - first) / 3;
    let old: Vec<&(i64, u64)> = pts.iter().filter(|p| p.0 <= first + third).collect();
    let new: Vec<&(i64, u64)> = pts.iter().filter(|p| p.0 >= last - third).collect();
    let old_at = old.iter().map(|p| p.0).max()?;
    let old_high = old.iter().map(|p| p.1).max()?;
    let new_at = new.iter().map(|p| p.0).min()?;
    let new_low = new.iter().map(|p| p.1).min()?;
    let ms = u64::try_from(new_at - old_at).ok().filter(|ms| *ms > 0)?;
    Some(new_low.saturating_sub(old_high) * 60_000 / ms)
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
