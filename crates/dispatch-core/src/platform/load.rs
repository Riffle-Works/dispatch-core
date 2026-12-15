//! One cheap look at how loaded this machine is: memory pressure, swap,
//! load and free disk. Reading only; `runner::pressure` judges it.

use std::path::Path;

use runner::pressure::Sample;

/// A look at the machine now, with free disk on `disk`'s volume. A reading
/// this OS does not give stays `None`.
pub fn sample(disk: &Path) -> Sample {
    let mut s = Sample {
        at_ms: kernel::now_ms(),
        cpus: std::thread::available_parallelism()
            .map_or(1, |n| u32::try_from(n.get()).unwrap_or(u32::MAX)),
        disk_free_mb: disk_free_mb(disk),
        ..Sample::default()
    };
    read_os(&mut s);
    s
}

/// One `sysctl` for all three: the values need no privileges, and safe
/// Rust has no `sysctlbyname`.
#[cfg(target_os = "macos")]
fn read_os(s: &mut Sample) {
    let out = std::process::Command::new("/usr/sbin/sysctl")
        .args([
            "-n",
            "kern.memorystatus_vm_pressure_level",
            "vm.swapusage",
            "vm.loadavg",
        ])
        .stderr(std::process::Stdio::null())
        .output();
    if let Ok(out) = out {
        let (memory, swap, load) =
            runner::pressure::parse_macos(&String::from_utf8_lossy(&out.stdout));
        s.memory = memory;
        s.swap_used_mb = swap;
        s.load1 = load;
    }
}

#[cfg(target_os = "linux")]
fn read_os(s: &mut Sample) {
    use runner::pressure::{load_from_proc, memory_from_psi, swap_from_meminfo};
    let read = |p: &str| std::fs::read_to_string(p).ok();
    s.memory = read("/proc/pressure/memory").and_then(|t| memory_from_psi(&t));
    s.swap_used_mb = read("/proc/meminfo").and_then(|t| swap_from_meminfo(&t));
    s.load1 = read("/proc/loadavg").and_then(|t| load_from_proc(&t));
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_os(_: &mut Sample) {}

#[cfg(unix)]
fn disk_free_mb(path: &Path) -> Option<u64> {
    let st = nix::sys::statvfs::statvfs(path).ok()?;
    let bytes = wide(st.blocks_available()).checked_mul(wide(st.fragment_size()))?;
    Some(bytes / (1024 * 1024))
}

/// As `u64`, whichever width this OS gives `statvfs`'s fields.
#[cfg(unix)]
fn wide(n: impl Into<u64>) -> u64 {
    n.into()
}

#[cfg(not(unix))]
fn disk_free_mb(_: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn this_machine_gives_a_sample() {
        let dir = tempfile::tempdir().unwrap();
        let s = super::sample(dir.path());
        assert!(s.cpus >= 1 && s.at_ms > 0);
        if cfg!(any(target_os = "macos", target_os = "linux")) {
            assert!(s.load1.is_some() && s.disk_free_mb.is_some(), "{s:?}");
        }
    }
}
