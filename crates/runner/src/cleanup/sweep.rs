//! Cleaning on its own: every half hour, the clean a person's "Clean up
//! now" would do, minus what only a person may ask for (removing under
//! `never`). Runs on its own thread, like the pull request watch.

use std::sync::Weak;
use std::time::Duration;

use super::apply::clean;
use super::settings::{self, Cleanup};
use super::targets::gather;
use crate::runtime::Runner;

/// The first sweep waits this long after the core starts.
const FIRST: Duration = Duration::from_mins(2);
const EVERY: Duration = Duration::from_mins(30);
const TICK: Duration = Duration::from_secs(1);

/// Run until the runner is gone. `DISPATCH_SWEEP=off` turns it off, for a
/// scratch core that must only ever dry-run.
pub fn work(runner: &Weak<Runner>) {
    if std::env::var("DISPATCH_SWEEP").is_ok_and(|v| v == "off") {
        return;
    }
    let mut wait = FIRST;
    loop {
        let mut slept = Duration::ZERO;
        while slept < wait {
            std::thread::sleep(TICK);
            slept += TICK;
            if runner.strong_count() == 0 {
                return;
            }
        }
        wait = EVERY;
        let Some(r) = runner.upgrade() else { return };
        once(&r);
    }
}

/// One sweep.
fn once(runner: &Runner) {
    let Ok(kernel) = runner.kernel() else { return };
    let Ok(s) = kernel.read(settings::read) else {
        return;
    };
    if s.cleanup == Cleanup::Never && !s.prune_build_output {
        return;
    }
    let Ok(targets) = gather(runner, &kernel) else {
        return;
    };
    let done = clean(&targets, &s, false, false, None);
    crate::rest::cleaned(runner, &kernel, &targets, &done);
    for item in done.items.iter().filter(|i| i.action != "keep") {
        let what = match &item.error {
            Some(err) => format!("could not {} {}: {err}", item.action, item.path),
            None => format!("{} {} ({})", item.action, item.path, item.why),
        };
        match &item.run {
            Some(run) if !run.is_empty() => {
                let _ = runner.log(&kernel, run, "system", &format!("worktrees: {what}"));
            }
            _ => eprintln!("worktrees: {what}"),
        }
    }
}
