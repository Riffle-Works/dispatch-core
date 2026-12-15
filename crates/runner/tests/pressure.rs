//! The machine-pressure verdict, fed synthetic samples.

use runner::pressure::{
    Memory, Sample, Thresholds, judge, load_from_proc, memory_from_psi, parse_macos,
    swap_from_meminfo,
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

fn verdict(was_busy: bool, earlier: Option<&Sample>, now: &Sample) -> (bool, String) {
    let v = judge(was_busy, earlier, now, &Thresholds::default());
    (v.busy, v.why.unwrap_or_default())
}

#[test]
fn a_calm_machine_and_one_that_says_nothing_are_not_busy() {
    assert_eq!(verdict(false, None, &calm()), (false, String::new()));
    let unknown = Sample {
        cpus: 8,
        ..Sample::default()
    };
    assert_eq!(
        verdict(true, Some(&unknown), &unknown),
        (false, String::new())
    );
}

#[test]
fn high_or_critical_memory_pressure_is_busy() {
    let warn = Sample {
        memory: Some(Memory::Warn),
        ..calm()
    };
    assert_eq!(
        verdict(false, None, &warn),
        (true, "memory pressure is high".into())
    );
    let critical = Sample {
        memory: Some(Memory::Critical),
        ..calm()
    };
    assert_eq!(
        verdict(false, None, &critical),
        (true, "memory pressure is critical".into())
    );
}

#[test]
fn load_over_one_and_a_half_per_core_is_busy_until_it_falls_under_one() {
    let heavy = Sample {
        load1: Some(12.0),
        ..calm()
    };
    assert_eq!(
        verdict(false, None, &heavy),
        (true, "CPU load 12 on 8 cores".into())
    );
    let easing = Sample {
        load1: Some(10.0),
        ..calm()
    };
    assert!(!verdict(false, None, &easing).0, "under the busy mark");
    assert!(verdict(true, None, &easing).0, "still over the calm mark");
    let eased = Sample {
        load1: Some(7.9),
        ..calm()
    };
    assert!(!verdict(true, None, &eased).0);
}

#[test]
fn swap_growing_fast_is_busy_but_swap_merely_in_use_is_not() {
    let earlier = calm();
    let grew = Sample {
        at_ms: 120_000,
        swap_used_mb: Some(1024 + 300),
        ..calm()
    };
    assert_eq!(
        verdict(false, Some(&earlier), &grew),
        (true, "swap grew 300 MB".into())
    );
    let slow = Sample {
        at_ms: 120_000,
        swap_used_mb: Some(1024 + 100),
        ..calm()
    };
    assert!(!verdict(false, Some(&earlier), &slow).0);
    assert!(verdict(true, Some(&earlier), &slow).0, "over the calm mark");
    let shrank = Sample {
        at_ms: 120_000,
        swap_used_mb: Some(10),
        ..calm()
    };
    assert!(!verdict(true, Some(&earlier), &shrank).0);
    // No earlier look: growth is unknown.
    assert!(!verdict(false, None, &grew).0);
}

#[test]
fn a_nearly_full_disk_is_busy_until_there_is_room_again() {
    let full = Sample {
        disk_free_mb: Some(2 * 1024 + 512),
        ..calm()
    };
    assert_eq!(
        verdict(false, None, &full),
        (true, "2.5 GB free on disk".into())
    );
    let some = Sample {
        disk_free_mb: Some(6 * 1024),
        ..calm()
    };
    assert!(!verdict(false, None, &some).0);
    assert!(verdict(true, None, &some).0);
}

#[test]
fn every_reason_is_said() {
    let both = Sample {
        memory: Some(Memory::Warn),
        load1: Some(16.0),
        ..calm()
    };
    assert_eq!(
        verdict(false, None, &both).1,
        "memory pressure is high; CPU load 16 on 8 cores"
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
        !judge(false, None, &heavy, &t).busy,
        "2.0 per core is under 2.5"
    );
    let heavier = Sample {
        load1: Some(20.0),
        ..calm()
    };
    assert!(judge(false, None, &heavier, &t).busy);
    assert!(judge(true, None, &heavy, &t).busy, "not yet under 2.0");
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
    assert!(!judge(false, None, &warn, &t).busy);
    let critical = Sample {
        memory: Some(Memory::Critical),
        ..calm()
    };
    let v = judge(false, None, &critical, &t);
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
        judge(true, None, &swamped, &t),
        runner::pressure::Verdict {
            busy: false,
            why: None
        }
    );
}
