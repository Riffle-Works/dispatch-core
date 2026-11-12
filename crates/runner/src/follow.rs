//! Following a run's log after `run.log` answered: each new entry as a
//! `run.entry` notification, in order, never one twice. A follower that
//! falls behind the live feed reads what it missed from the database.

use std::sync::Arc;

use kernel::events::StreamTask;
use tokio::sync::broadcast::{self, error::RecvError};

use crate::runtime::{EntryEvent, Runner};
use crate::store;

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
