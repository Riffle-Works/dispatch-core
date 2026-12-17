//! How long a verify step may run. Its limit counts only the time the
//! machine was calm: while the check slots' busy mark is up, a cold build
//! crawls for reasons of its own, and that time is not held against it. A
//! step held busy for [`CEILING_LIMITS`] limits of wall time is stopped all
//! the same, so a hung one still ends.
//!
//! A step stopped by its limit timed out; it did not fail. It runs once more
//! per head, by itself, once the machine is calm ([`run_again`]).

use std::time::Duration;

use crate::config::VerifyStep;
use crate::verify::Outcome;

/// How long a step may run when it sets no `timeoutMinutes`.
pub const DEFAULT_LIMIT: Duration = Duration::from_mins(20);
/// How many limits of wall time a step may take in all, busy or not.
pub const CEILING_LIMITS: u32 = 4;

/// The time one step has used.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    limit: Duration,
    counted: Duration,
    wall: Duration,
}

impl Clock {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            counted: Duration::ZERO,
            wall: Duration::ZERO,
        }
    }

    /// `dt` passed, with the machine busy or not: whether the step is now
    /// out of time.
    pub fn pass(&mut self, dt: Duration, busy: bool) -> bool {
        self.wall += dt;
        if !busy {
            self.counted += dt;
        }
        self.counted >= self.limit || self.wall >= self.limit * CEILING_LIMITS
    }

    /// The calm time counted against the limit.
    pub fn counted(&self) -> Duration {
        self.counted
    }

    /// All the time it ran.
    pub fn wall(&self) -> Duration {
        self.wall
    }
}

/// The limit `step` runs under.
pub fn limit(step: &VerifyStep) -> Duration {
    step.timeout_minutes
        .filter(|m| m.is_finite() && *m > 0.0)
        .map_or(DEFAULT_LIMIT, |m| Duration::from_secs_f64(m * 60.0))
}

/// Whether the checks in `outcomes`, run at `head`, run again: the step that
/// stopped them timed out, and no timed-out check has run again at this head
/// yet (`retried` is the head one last did).
pub fn run_again(outcomes: &[Outcome], retried: Option<&str>, head: &str) -> bool {
    outcomes.iter().any(|o| !o.ok && o.timed_out) && retried != Some(head)
}
