//! The machine-pressure verdict, fed synthetic samples.

use runner::pressure::{
    Memory, Sample, Thresholds, judge, load_from_proc, memory_from_psi, parse_macos,
    swap_from_meminfo, swap_rate,
};

fn calm() -> Sample {
    Sample {
        at_ms: 60_000,
        memory: Some(Memory::Normal),
        swap_used_mb: Some(1024),
        load1: Some(4.0),
        cpus: 8,
        disk_free_mb: Some(100 * 1024),
    }
}

fn verdict(was_busy: bool, earlier: &[Sample], now: &Sample) -> (bool, String) {
    let v = judge(was_busy, earlier, now, &Thresholds::default());
    (v.busy, v.why.unwrap_or_default())
}

/// A minute of looks every five seconds, swap reading as `swap` gives for
/// each; the last is now, the rest came before.
fn minute(swap: impl Fn(i64) -> u64) -> (Vec<Sample>, Sample) {
    let mut looks: Vec<Sample> = (0..=12)
        .map(|i| Sample {
            at_ms: i * 5_000,
            swap_used_mb: Some(swap(i)),
            ..calm()
        })
        .collect();
    let now = looks.pop().unwrap();
    (looks, now)
}

#[test]
fn a_calm_machine_and_one_that_says_nothing_are_not_busy() {
    assert_eq!(verdict(false, &[], &calm()), (false, String::new()));
    let unknown = Sample {
        cpus: 8,
        ..Sample::default()
    };
    assert_eq!(
        verdict(true, std::slice::from_ref(&unknown), &unknown),
        (false, String::new())
    );
}

#[test]
fn critical_memory_pressure_is_busy_but_high_alone_is_how_macos_rests() {
    let warn = Sample {
        memory: Some(Memory::Warn),
        ..calm()
    };
    assert_eq!(verdict(false, &[], &warn), (false, String::new()));
    let critical = Sample {
        memory: Some(Memory::Critical),
        ..calm()
    };
    assert_eq!(
        verdict(false, &[], &critical),
        (true, "memory pressure is critical".into())
    );
}

#[test]
fn high_memory_pressure_counts_while_swap_grows_past_the_calm_mark() {
    // 100 MB a minute: under the busy mark (256), over the calm one (64).
    let (earlier, now) = minute(|i| 1024 + 100 * u64::try_from(i).unwrap() / 12);
    let warn = Sample {
        memory: Some(Memory::Warn),
        ..now.clone()
    };
    assert_eq!(
        verdict(false, &earlier, &warn),
        (true, "memory pressure is high and swap grows".into())
    );
    assert!(!verdict(false, &earlier, &now).0, "normal pressure");
    let critical_only = Thresholds {
        memory: Memory::Critical,
        ..Thresholds::default()
    };
    assert!(!judge(false, &earlier, &warn, &critical_only).busy);
}

#[test]
fn load_over_one_and_a_half_per_core_is_busy_until_it_falls_under_one() {
    let heavy = Sample {
        load1: Some(12.0),
        ..calm()
    };
    assert_eq!(
        verdict(false, &[], &heavy),
        (true, "CPU load 12 on 8 cores".into())
    );
    let easing = Sample {
        load1: Some(10.0),
        ..calm()
    };
    assert!(!verdict(false, &[], &easing).0, "under the busy mark");
    assert!(verdict(true, &[], &easing).0, "still over the calm mark");
    let eased = Sample {
        load1: Some(7.9),
        ..calm()
    };
    assert!(!verdict(true, &[], &eased).0);
}

#[test]
fn swap_growing_fast_is_busy_but_swap_merely_in_use_is_not() {
    let rising = |per_min: u64| minute(move |i| 1024 + per_min * u64::try_from(i).unwrap() / 12);
    let (earlier, now) = rising(300);
    assert_eq!(
        verdict(false, &earlier, &now),
        (true, "swap grew 300 MB a minute".into())
    );
    let (earlier, slow) = rising(100);
    assert!(!verdict(false, &earlier, &slow).0);
    assert!(verdict(true, &earlier, &slow).0, "over the calm mark");
    let (earlier, shrank) = minute(|i| 4096 - 100 * u64::try_from(i).unwrap());
    assert!(!verdict(true, &earlier, &shrank).0);
    let (earlier, flat) = minute(|_| 11_000);
    assert!(!verdict(true, &earlier, &flat).0);
}

#[test]
fn swap_files_coming_and_going_are_not_growth() {
    // Readings from an M-series Mac at rest, five seconds apart: swap files
    // added and dropped swing the total by a gigabyte with no trend.
    let seen = [
        11_660, 11_925, 11_445, 11_093, 10_965, 11_471, 12_276, 11_009, 10_910, 11_804, 12_120,
        12_164, 12_300,
    ];
    let (earlier, now) = minute(|i| seen[usize::try_from(i).unwrap()]);
    assert_eq!(swap_rate(&earlier, &now), Some(0));
    assert!(!verdict(false, &earlier, &now).0);
    // The last reading alone jumping is no trend either.
    let (earlier, now) = minute(|i| if i == 12 { 13_000 } else { 11_000 });
    assert!(!verdict(true, &earlier, &now).0);
}

#[test]
fn swap_growth_needs_a_trend_of_three_quarters_of_a_minute() {
    // Just after the core starts: one look before, five seconds ago.
    let before = Sample {
        at_ms: 0,
        swap_used_mb: Some(1024),
        ..calm()
    };
    let jumped = Sample {
        at_ms: 5_000,
        swap_used_mb: Some(1024 + 500),
        ..calm()
    };
    assert_eq!(swap_rate(std::slice::from_ref(&before), &jumped), None);
    assert!(!verdict(false, &[before], &jumped).0);
    // No look before: growth is unknown.
    let (_, now) = minute(|i| 1024 + 100 * u64::try_from(i).unwrap());
    assert!(!verdict(false, &[], &now).0);
    // 40 seconds of steep growth is still too short.
    let (earlier, now) = minute(|i| 1024 + 100 * u64::try_from(i).unwrap());
    assert!(!verdict(false, &earlier[4..], &now).0);
    assert!(verdict(false, &earlier, &now).0, "a full minute is enough");
}

#[test]
fn a_gap_in_the_looks_such_as_a_sleep_breaks_the_trend() {
    let (mut earlier, now) = minute(|i| 1024 + 100 * u64::try_from(i).unwrap());
    // Asleep for 25 seconds after the second look.
    earlier.drain(2..6);
    assert_eq!(swap_rate(&earlier, &now), None);
    assert!(!verdict(false, &earlier, &now).0);
}

#[test]
fn a_nearly_full_disk_is_busy_until_there_is_room_again() {
    let full = Sample {
        disk_free_mb: Some(2 * 1024 + 512),
        ..calm()
    };
    assert_eq!(
        verdict(false, &[], &full),
        (true, "2.5 GB free on disk".into())
    );
    let some = Sample {
        disk_free_mb: Some(6 * 1024),
        ..calm()
    };
    assert!(!verdict(false, &[], &some).0);
    assert!(verdict(true, &[], &some).0);
}

#[test]
fn every_reason_is_said() {
    let both = Sample {
        memory: Some(Memory::Critical),
        load1: Some(16.0),
        ..calm()
    };
    assert_eq!(
        verdict(false, &[], &both).1,
        "memory pressure is critical; CPU load 16 on 8 cores"
    );
}

#[test]
fn the_os_readings_parse() {
    let mac =
        "2\ntotal = 7168.00M  used = 6076.50M  free = 1091.50M  (encrypted)\n{ 2.82 6.08 7.69 }\n";
    assert_eq!(
        parse_macos(mac),
        (Some(Memory::Warn), Some(6076), Some(2.82))
    );
    assert_eq!(parse_macos(""), (None, None, None));
    let psi = "some avg10=12.50 avg60=3.00 avg300=1.00 total=1\nfull avg10=1.00 avg60=0 avg300=0 total=1\n";
    assert_eq!(memory_from_psi(psi), Some(Memory::Warn));
    assert_eq!(
        memory_from_psi("some avg10=0.00 avg60=0"),
        Some(Memory::Normal)
    );
    assert_eq!(load_from_proc("3.10 2.00 1.00 2/300 123\n"), Some(3.1));
    let meminfo = "MemTotal: 100 kB\nSwapTotal: 4194304 kB\nSwapFree: 3145728 kB\n";
    assert_eq!(swap_from_meminfo(meminfo), Some(1024));
}

#[test]
fn thresholds_set_where_busy_starts_and_ends() {
    let t = Thresholds {
        load_busy: 2.5,
        load_calm: 2.0,
        ..Thresholds::default()
    };
    let heavy = Sample {
        load1: Some(16.0),
        ..calm()
    };
    assert!(
        !judge(false, &[], &heavy, &t).busy,
        "2.0 per core is under 2.5"
    );
    let heavier = Sample {
        load1: Some(20.0),
        ..calm()
    };
    assert!(judge(false, &[], &heavier, &t).busy);
    assert!(judge(true, &[], &heavy, &t).busy, "not yet under 2.0");
}

#[test]
fn memory_set_to_critical_lets_warn_pass() {
    let t = Thresholds {
        memory: Memory::Critical,
        ..Thresholds::default()
    };
    let warn = Sample {
        memory: Some(Memory::Warn),
        ..calm()
    };
    assert!(!judge(false, &[], &warn, &t).busy);
    let critical = Sample {
        memory: Some(Memory::Critical),
        ..calm()
    };
    let v = judge(false, &[], &critical, &t);
    assert_eq!(v.why.as_deref(), Some("memory pressure is critical"));
}

#[test]
fn turned_off_the_machine_is_never_busy() {
    let t = Thresholds {
        on: false,
        ..Thresholds::default()
    };
    let swamped = Sample {
        memory: Some(Memory::Critical),
        load1: Some(80.0),
        disk_free_mb: Some(10),
        ..calm()
    };
    assert_eq!(
        judge(true, &[], &swamped, &t),
        runner::pressure::Verdict {
            busy: false,
            why: None
        }
    );
}
