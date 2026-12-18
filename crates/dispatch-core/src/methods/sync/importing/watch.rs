//! An import following its Linear reads: counting issues as pages come
//! in, and waiting out a rate limit or a network failure where the status
//! shows it, until the retry is due or the import is cancelled.

use std::sync::Arc;
use std::time::Duration;

use integrate::tracker::TrackerError;
use integrate::watch::Watch;

use super::jobs::Ticket;
use super::progress::{Paused, Phase, retry_at};

/// The longest sleep between two looks for a cancel while paused.
const LOOK_EVERY: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub struct ImportWatch {
    pub ticket: Arc<Ticket>,
}

impl Watch for ImportWatch {
    fn read(&self, what: &str, count: usize) -> bool {
        if what == "issues" {
            self.ticket.update(kernel::now_ms(), |p| {
                if matches!(p.phase, Phase::Reading | Phase::Pairing) {
                    p.done += count as u64;
                }
            });
        }
        !self.ticket.cancelled()
    }

    fn failed(&self, error: &TrackerError, attempt: u32) -> bool {
        let now = kernel::now_ms();
        let Some(until_ms) = retry_at(error, attempt, now) else {
            return false;
        };
        self.ticket.update(now, |p| {
            p.paused = Some(Paused {
                reason: error.message.clone(),
                until_ms,
                attempt,
            });
        });
        let go_on = loop {
            if self.ticket.cancelled() {
                break false;
            }
            let left = until_ms - kernel::now_ms();
            if left <= 0 {
                break true;
            }
            let left = Duration::from_millis(u64::try_from(left).unwrap_or(0));
            std::thread::sleep(left.min(LOOK_EVERY));
        };
        self.ticket.update(kernel::now_ms(), |p| p.paused = None);
        go_on
    }
}

#[cfg(test)]
mod tests {
    use integrate::tracker::ErrorKind;

    use super::super::jobs::Imports;
    use super::*;

    #[test]
    fn a_rate_limit_shows_as_paused_until_its_retry_and_a_cancel_ends_the_wait() {
        let imports = Arc::new(Imports::default());
        let ticket = Arc::new(imports.start("p", 0).unwrap());
        let watch = ImportWatch {
            ticket: ticket.clone(),
        };
        let limited = |ms| {
            TrackerError::new(
                ErrorKind::RateLimit {
                    retry_after_ms: Some(kernel::now_ms() + ms),
                },
                "Linear rate limit",
            )
        };
        std::thread::scope(|s| {
            let waiting = s.spawn(|| watch.failed(&limited(300), 1));
            std::thread::sleep(Duration::from_millis(100));
            let paused = imports.status(Some("p"))[0].paused.clone().unwrap();
            assert_eq!(
                (paused.reason.as_str(), paused.attempt),
                ("Linear rate limit", 1)
            );
            assert!(waiting.join().unwrap(), "tried again once the wait is over");
        });
        assert!(imports.status(Some("p"))[0].paused.is_none());

        std::thread::scope(|s| {
            let waiting = s.spawn(|| watch.failed(&limited(60_000), 2));
            std::thread::sleep(Duration::from_millis(50));
            imports.cancel("p", 1);
            assert!(!waiting.join().unwrap(), "a cancel ends a long wait");
        });
        assert!(!watch.read("issues", 25), "and stops the read");
        assert!(
            !watch.failed(&TrackerError::new(ErrorKind::Auth, "refused"), 1),
            "a refused key is not waited on"
        );
    }

    #[test]
    fn issues_read_count_while_reading_and_other_lists_do_not() {
        let imports = Arc::new(Imports::default());
        let ticket = Arc::new(imports.start("p", 0).unwrap());
        ticket.update(0, |p| p.enter(Phase::Reading, None, 0));
        let watch = ImportWatch { ticket };
        assert!(watch.read("issues", 25));
        assert!(watch.read("members", 40));
        assert!(watch.read("issues", 3));
        assert_eq!(imports.status(None)[0].done, 28);
    }
}
