//! What keeps a stuck core stoppable and its freezes named.
//!
//! A stop signal is heard on its own thread, apart from the runtime that
//! serves calls: a core whose every worker waits on the store still hears
//! it, asks itself to stop, and, if it has not stopped in a few seconds,
//! exits anyway. Another thread logs whoever has held the store too long,
//! so a freeze says where it is.

use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use kernel::Kernel;

use crate::platform;
use crate::server::log;

/// How long a core asked to stop has to stop on its own before it exits.
pub const STOP_DEADLINE: Duration = Duration::from_secs(5);

/// A hold of the store this long is logged.
const HELD_TOO_LONG: Duration = Duration::from_secs(20);

/// A hold this long is logged when it ends, at most every few seconds.
const HELD_SLOW: Duration = Duration::from_millis(250);

/// How often the store's holder is looked at.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// Hear SIGTERM and SIGINT (Ctrl-C on Windows) on a thread of their own.
/// `leftovers` are removed before a forced exit, as a clean stop would.
pub fn hear_stop(kernel: &Arc<Kernel>, leftovers: Vec<PathBuf>) {
    let kernel = Arc::downgrade(kernel);
    let spawned = std::thread::Builder::new()
        .name("stop-signal".into())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                log("cannot listen for stop signals");
                return;
            };
            runtime.block_on(platform::stop_requested());
            log("asked to stop by a signal");
            if let Some(kernel) = kernel.upgrade() {
                kernel.request_stop();
            }
            std::thread::sleep(STOP_DEADLINE);
            let held = kernel
                .upgrade()
                .and_then(|k| k.store_held_longer_than(Duration::ZERO))
                .map_or_else(String::new, |h| format!("; the store is held by {h}"));
            log(&format!(
                "core did not stop within {}s{held}; exiting anyway",
                STOP_DEADLINE.as_secs()
            ));
            for path in leftovers {
                let _ = std::fs::remove_file(path);
            }
            std::process::exit(0);
        });
    if let Err(err) = spawned {
        log(&format!("cannot listen for stop signals: {err}"));
    }
}

/// How often a core with an owner checks that its owner still runs.
const OWNER_EVERY: Duration = Duration::from_secs(1);

/// Stop once the process named by `DISPATCH_EXIT_WITH_PID` is gone. Tests
/// set it to their own pid, so a test run killed before its sessions drop
/// (a timeout, a cancelled agent) leaves no core behind.
pub fn exit_with_owner(kernel: &Arc<Kernel>) {
    let Some(owner) = std::env::var("DISPATCH_EXIT_WITH_PID")
        .ok()
        .and_then(|pid| pid.parse::<u32>().ok())
    else {
        return;
    };
    let kernel = Arc::downgrade(kernel);
    let spawned = std::thread::Builder::new()
        .name("owner-watch".into())
        .spawn(move || {
            loop {
                std::thread::sleep(OWNER_EVERY);
                let Some(kernel) = kernel.upgrade() else {
                    return;
                };
                if !terminals::platform::alive(owner) {
                    log(&format!(
                        "process {owner} that owns this core is gone; stopping"
                    ));
                    kernel.request_stop();
                    return;
                }
            }
        });
    if let Err(err) = spawned {
        log(&format!("cannot watch the owning process: {err}"));
    }
}

/// Log, once per hold, whoever has held the store too long, and each slow
/// hold as it ends.
pub fn watch_store(kernel: &Arc<Kernel>) {
    kernel.log_holds_over(HELD_SLOW);
    let kernel: Weak<Kernel> = Arc::downgrade(kernel);
    let _ = std::thread::Builder::new()
        .name("store-watch".into())
        .spawn(move || {
            let mut told = None;
            loop {
                std::thread::sleep(LOOK_EVERY);
                let Some(kernel) = kernel.upgrade() else {
                    return;
                };
                match kernel.store_held_longer_than(HELD_TOO_LONG) {
                    Some(h) if told != Some((h.at, h.since)) => {
                        log(&format!("the store has been held too long: {h}"));
                        told = Some((h.at, h.since));
                    }
                    Some(_) => {}
                    None => told = None,
                }
            }
        });
}
