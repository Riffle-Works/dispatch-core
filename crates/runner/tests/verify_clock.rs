//! A verify step's time limit counts only the time the machine was calm, so
//! a step slowed by a busy machine is not stopped for it; a step that does
//! run out of time is called timed out, and runs once more per head.

use std::time::Duration;

use runner::config::VerifyStep;
use runner::verify::Outcome;
use runner::verify_clock::{CEILING_LIMITS, Clock, DEFAULT_LIMIT, limit, run_again};

const SEC: Duration = Duration::from_secs(1);

#[test]
fn time_while_the_machine_is_busy_does_not_count() {
    let mut clock = Clock::new(10 * SEC);
    for _ in 0..20 {
        assert!(!clock.pass(SEC, true), "busy seconds never run it out");
    }
    assert_eq!(clock.counted(), Duration::ZERO);
    for n in 1..10 {
        assert!(!clock.pass(SEC, false), "{n} calm seconds are under 10");
    }
    assert!(clock.pass(SEC, false), "the tenth calm second runs it out");
    assert_eq!(clock.counted(), 10 * SEC);
}

#[test]
fn a_step_held_busy_forever_still_stops_at_the_ceiling() {
    let mut clock = Clock::new(10 * SEC);
    let wall = 10 * CEILING_LIMITS;
    for _ in 1..wall {
        assert!(!clock.pass(SEC, true));
    }
    assert!(clock.pass(SEC, true), "stopped after {wall}s of wall time");
}

fn step(timeout_minutes: Option<f64>) -> VerifyStep {
    VerifyStep {
        name: "check".into(),
        command: "just check".into(),
        timeout_minutes,
    }
}

#[test]
fn a_step_takes_its_own_limit_or_the_default() {
    assert_eq!(limit(&step(None)), DEFAULT_LIMIT);
    assert_eq!(DEFAULT_LIMIT, Duration::from_mins(20));
    assert_eq!(limit(&step(Some(45.0))), Duration::from_mins(45));
    assert_eq!(limit(&step(Some(0.5))), 30 * SEC);
}

fn outcome(ok: bool, timed_out: bool) -> Outcome {
    Outcome {
        name: "check".into(),
        command: "just check".into(),
        ok,
        code: if ok { Some(0) } else { None },
        timed_out,
        output: String::new(),
    }
}

#[test]
fn a_timed_out_step_runs_again_once_per_head() {
    let out = [outcome(true, false), outcome(false, true)];
    assert!(run_again(&out, None, "abc"), "first time out at this head");
    assert!(
        !run_again(&out, Some("abc"), "abc"),
        "it already ran again at this head"
    );
    assert!(
        run_again(&out, Some("old"), "abc"),
        "a new head earns a new try"
    );
    let failed = [outcome(false, false)];
    assert!(!run_again(&failed, None, "abc"), "a failure is not retried");
    assert!(!run_again(&[outcome(true, false)], None, "abc"));
}
