//! What an import is doing, as `linear.import.status` shows it, and the
//! decisions about its pace: when to say so, how long to wait after Linear
//! refuses or the network fails, and how long to rest between pages. Values
//! in, values out: nothing here sleeps or writes.

use std::time::Duration;

use integrate::tracker::{ErrorKind, TrackerError};
use schemars::JsonSchema;
use serde::Serialize;

/// Where an import is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// Waiting for another import to finish: one runs at a time.
    Queued,
    /// Reading the team from Linear, page by page.
    Reading,
    /// Writing what was read onto the board, one transaction per page.
    Saving,
    /// Pairing each issue with its task, so later syncs never copy one
    /// again.
    Pairing,
    Done,
    /// Stopped by an error; `errors` says which.
    Failed,
    /// Stopped by `linear.import.cancel`. What was saved stays.
    Cancelled,
}

impl Phase {
    pub fn over(self) -> bool {
        matches!(self, Phase::Done | Phase::Failed | Phase::Cancelled)
    }
}

/// A wait after Linear said to slow down or the network failed. The
/// import tries again at `until_ms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Paused {
    /// What failed, as observed: `Linear rate limit`, a network error.
    pub reason: String,
    pub until_ms: i64,
    /// Which retry this is, from 1.
    pub attempt: u32,
}

/// Errors kept in a status; past this only `errorCount` grows.
pub const ERRORS_KEPT: usize = 50;

/// One project's import, as `linear.import.status` reports it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub project: String,
    pub phase: Phase,
    /// Reading: issues read so far. Saving: steps written (an issue, a
    /// comment, a link, a label…). Pairing: issues paired.
    pub done: u64,
    /// What `done` counts up to, once known: Linear does not say how many
    /// issues a team has until the last page is read.
    pub total: Option<u64>,
    /// The first errors, in the order seen. A failed step is listed and
    /// the rest still run; running the import again plans it again.
    pub errors: Vec<String>,
    pub error_count: u64,
    /// Set while waiting to try Linear again.
    pub paused: Option<Paused>,
    /// A cancel was asked; the import stops at the end of its page.
    pub cancelling: bool,
    pub started_at_ms: i64,
    pub updated_at_ms: i64,
    pub finished_at_ms: Option<i64>,
}

impl Progress {
    pub fn new(project: &str, now_ms: i64) -> Self {
        Progress {
            project: project.to_owned(),
            phase: Phase::Queued,
            done: 0,
            total: None,
            errors: Vec::new(),
            error_count: 0,
            paused: None,
            cancelling: false,
            started_at_ms: now_ms,
            updated_at_ms: now_ms,
            finished_at_ms: None,
        }
    }

    /// Enter `phase`, counting from zero again.
    pub fn enter(&mut self, phase: Phase, total: Option<u64>, now_ms: i64) {
        self.phase = phase;
        self.done = 0;
        self.total = total;
        self.paused = None;
        self.updated_at_ms = now_ms;
        if phase.over() {
            self.finished_at_ms = Some(now_ms);
        }
    }

    pub fn error(&mut self, error: String) {
        self.error_count += 1;
        if self.errors.len() < ERRORS_KEPT {
            self.errors.push(error);
        }
    }
}

/// At most one progress event per this long, per import: about two a
/// second, whatever the team's size.
pub const SAY_EVERY_MS: i64 = 500;

/// When the next progress event is due.
#[derive(Debug, Clone, Default)]
pub struct Pace {
    last_ms: Option<i64>,
}

impl Pace {
    /// Whether to say how far the import is now. `force` (a new phase, a
    /// pause, the end) always says so; anything else waits its turn.
    pub fn due(&mut self, now_ms: i64, force: bool) -> bool {
        let due = force || self.last_ms.is_none_or(|l| now_ms - l >= SAY_EVERY_MS);
        if due {
            self.last_ms = Some(now_ms);
        }
        due
    }
}

/// Retries of one request before the import gives up on it.
pub const MAX_ATTEMPTS: u32 = 8;
/// A rate limit that names no reset waits this long.
const RATE_WAIT_MS: i64 = 60_000;
/// The longest wait after a network failure.
const NETWORK_WAIT_MAX_MS: i64 = 60_000;

/// When to try again after `error` on the `attempt`th retry (from 1), or
/// `None` to stop: a refused key or a bad answer will not mend by waiting.
pub fn retry_at(error: &TrackerError, attempt: u32, now_ms: i64) -> Option<i64> {
    if attempt > MAX_ATTEMPTS {
        return None;
    }
    match error.kind {
        ErrorKind::RateLimit { retry_after_ms } => Some(
            retry_after_ms
                .filter(|at| *at > now_ms)
                .unwrap_or(now_ms + RATE_WAIT_MS),
        ),
        ErrorKind::Network => {
            let wait = 1000_i64 << attempt.saturating_sub(1).min(6);
            Some(now_ms + wait.min(NETWORK_WAIT_MAX_MS))
        }
        ErrorKind::Auth | ErrorKind::Api => None,
    }
}

/// The longest rest between two pages.
const REST_MAX: Duration = Duration::from_millis(250);

/// How long to rest after a page that took `worked`: as long again, so an
/// import keeps at most half of one core and the store is free between
/// pages for everything else.
pub fn rest_after(worked: Duration) -> Duration {
    worked.min(REST_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_said_at_most_twice_a_second_but_a_forced_line_always_goes() {
        let mut pace = Pace::default();
        let said = (0..1000_i64).filter(|ms| pace.due(*ms * 10, false)).count();
        assert_eq!(said, 20, "10 s of updates every 10 ms");
        assert!(pace.due(9_991, true), "a forced line is never held");
        assert!(!pace.due(9_992, false));
    }

    #[test]
    fn a_rate_limit_waits_for_its_reset_and_a_network_error_backs_off() {
        let limited = |at| TrackerError::new(ErrorKind::RateLimit { retry_after_ms: at }, "x");
        assert_eq!(retry_at(&limited(Some(5_000)), 1, 1_000), Some(5_000));
        assert_eq!(
            retry_at(&limited(Some(500)), 1, 1_000),
            Some(61_000),
            "a reset already past waits the default"
        );
        assert_eq!(retry_at(&limited(None), 1, 0), Some(60_000));
        let net = TrackerError::new(ErrorKind::Network, "x");
        assert_eq!(retry_at(&net, 1, 0), Some(1_000));
        assert_eq!(retry_at(&net, 3, 0), Some(4_000));
        assert_eq!(retry_at(&net, 8, 0), Some(60_000), "capped");
        assert_eq!(retry_at(&net, MAX_ATTEMPTS + 1, 0), None, "then gives up");
        assert_eq!(
            retry_at(&TrackerError::new(ErrorKind::Auth, "x"), 1, 0),
            None
        );
        assert_eq!(
            retry_at(&TrackerError::new(ErrorKind::Api, "x"), 1, 0),
            None
        );
    }

    #[test]
    fn a_page_is_followed_by_a_rest_as_long_up_to_a_cap() {
        assert_eq!(
            rest_after(Duration::from_millis(40)),
            Duration::from_millis(40)
        );
        assert_eq!(rest_after(Duration::from_secs(3)), REST_MAX);
    }

    #[test]
    fn errors_past_the_kept_few_are_counted_not_listed() {
        let mut p = Progress::new("p", 0);
        for i in 0..ERRORS_KEPT + 5 {
            p.error(format!("e{i}"));
        }
        assert_eq!(p.errors.len(), ERRORS_KEPT);
        assert_eq!(p.error_count, (ERRORS_KEPT + 5) as u64);
        p.enter(Phase::Done, None, 9);
        assert_eq!(p.finished_at_ms, Some(9));
    }
}
