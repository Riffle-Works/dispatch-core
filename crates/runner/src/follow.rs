//! Following a run's log after `run.log` answered: each new entry as a
//! `run.entry` notification, in order, never one twice. A follower that
//! falls behind the live feed reads what it missed from the database.

use std::sync::Arc;

use kernel::events::StreamTask;
use tokio::sync::broadcast::{self, error::RecvError};

use crate::runtime::{EntryEvent, RemoteLog, Runner};
use crate::store;

/// How often a teammate's run's log is read again while followed.
const REMOTE_POLL: std::time::Duration = std::time::Duration::from_secs(1);
/// The longest wait between reads after errors in a row.
const REMOTE_BACKOFF_MAX: std::time::Duration = std::time::Duration::from_secs(60);

/// The stream `run.log` starts for a teammate's run: its log read again
/// every second from chunk `next` on, each entry after `last` sent once.
pub fn remote(remote: Arc<dyn RemoteLog>, run: String, mut last: u64, mut next: u64) -> StreamTask {
    Box::new(move |out| {
        Box::pin(async move {
            let mut wait = REMOTE_POLL;
            loop {
                tokio::time::sleep(wait).await;
                if out.is_closed() {
                    return;
                }
                // The read talks to the server; keep it off the runtime's threads.
                let (r, at) = (remote.clone(), run.clone());
                let read = tokio::task::spawn_blocking(move || r.read(&at, next)).await;
                let Ok(Ok(Some((entries, after)))) = read else {
                    wait = (wait * 2).min(REMOTE_BACKOFF_MAX);
                    continue;
                };
                wait = REMOTE_POLL;
                next = after;
                for entry in entries {
                    if entry.n <= last {
                        continue;
                    }
                    last = entry.n;
                    let event = EntryEvent {
                        run: run.clone(),
                        entry,
                    };
                    if out.send(note(&event)).await.is_err() {
                        return;
                    }
                }
                if out.is_closed() {
                    return;
                }
            }
        })
    })
}

fn note(event: &EntryEvent) -> String {
    let params = serde_json::to_value(event).unwrap_or_default();
    kernel::rpc::notification("run.entry", &params).to_string()
}

/// The stream `run.log` starts, from entry `last` on.
pub fn task(
    runner: Arc<Runner>,
    run: String,
    mut last: u64,
    mut rx: broadcast::Receiver<Arc<EntryEvent>>,
) -> StreamTask {
    Box::new(move |out| {
        Box::pin(async move {
            loop {
                let missed = match rx.recv().await {
                    Ok(event) if event.run == run => {
                        if event.entry.n <= last {
                            continue;
                        }
                        if event.entry.n == last + 1 {
                            last = event.entry.n;
                            if out.send(note(&event)).await.is_err() {
                                return;
                            }
                            continue;
                        }
                        true
                    }
                    Ok(_) => continue,
                    Err(RecvError::Lagged(_)) => true,
                    Err(RecvError::Closed) => return,
                };
                if missed {
                    let Ok(kernel) = runner.kernel() else { return };
                    let Ok(entries) = kernel.read(|c| store::entries(c, &run, last)) else {
                        return;
                    };
                    for entry in entries {
                        last = entry.n;
                        let event = EntryEvent {
                            run: run.clone(),
                            entry,
                        };
                        if out.send(note(&event)).await.is_err() {
                            return;
                        }
                    }
                }
            }
        })
    })
}
