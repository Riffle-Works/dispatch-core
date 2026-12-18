//! Someone following a long read from a service: told as each page comes
//! in, and asked whether a request that failed in a way time may mend (a
//! rate limit, the network) should be tried again. The watcher does the
//! waiting, so it can say it waits and stop waiting when told to.

use crate::tracker::{ErrorKind, TrackerError};

pub trait Watch: std::fmt::Debug {
    /// `count` more of `what` (`issues`, `members`…) were read. `false`
    /// stops the read: it fails with [`stopped`].
    fn read(&self, what: &str, count: usize) -> bool;
    /// The `attempt`th retry (from 1) of a request that failed with
    /// `error` is due: wait as long as it should, then answer whether to
    /// try. `false` gives up, and the request fails with `error`.
    fn failed(&self, error: &TrackerError, attempt: u32) -> bool;
}

/// Whether waiting may mend `error`.
pub fn passing(error: &TrackerError) -> bool {
    matches!(error.kind, ErrorKind::RateLimit { .. } | ErrorKind::Network)
}

/// The error a read stopped by its watcher fails with.
pub fn stopped() -> TrackerError {
    TrackerError::new(ErrorKind::Api, "the read was stopped")
}
