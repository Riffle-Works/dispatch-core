//! The browser sign-in to Linear that is waiting, if any: the loopback
//! listener's thread and how it ended, so `linear.whoami` can tell the
//! CLI waiting on it when the browser landed.
//!
//! It lives in the core, not the CLI: the core keeps the PKCE verifier,
//! exchanges the code and keeps the token, so neither crosses the API.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use super::callback::{self, Ended};

/// Where the last browser sign-in got to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Idle,
    Waiting,
    Failed(String),
}

type Running = (Arc<AtomicBool>, JoinHandle<()>);

/// Finishes a sign-in from the request target the browser landed on:
/// the person's name, or why not.
pub type Finish = Box<dyn FnOnce(&str) -> Result<String, String> + Send>;

#[derive(Debug, Default)]
pub struct Browser {
    status: Arc<Mutex<Status>>,
    running: Mutex<Option<Running>>,
}

impl Browser {
    pub fn status(&self) -> Status {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set(status: &Mutex<Status>, to: Status) {
        *status.lock().unwrap_or_else(PoisonError::into_inner) = to;
    }

    /// Stop a waiting listener, and forget how the last one ended.
    pub fn stop(&self) {
        let running = self
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((cancel, thread)) = running {
            cancel.store(true, Ordering::SeqCst);
            let _ = thread.join();
        }
        Self::set(&self.status, Status::Idle);
    }

    /// Listen on 127.0.0.1 at `port` for the landing with `state`, in a
    /// thread, replacing any listener already waiting. The bound port, or
    /// the error binding it (the port is taken).
    pub fn begin(&self, port: u16, state: String, finish: Finish) -> std::io::Result<u16> {
        self.stop();
        let listener = callback::bind(port)?;
        let bound = listener.local_addr()?.port();
        let cancel = Arc::new(AtomicBool::new(false));
        let status = self.status.clone();
        Self::set(&status, Status::Waiting);
        let stop = cancel.clone();
        let thread = std::thread::spawn(move || {
            let ended = callback::serve(
                &listener,
                &state,
                Instant::now() + callback::WAIT,
                &stop,
                finish,
            );
            let to = match ended {
                Ended::Finished(Ok(_)) => Status::Idle,
                Ended::Finished(Err(why)) => Status::Failed(why),
                Ended::TimedOut => {
                    Status::Failed("no answer came back from the browser within 5 minutes".into())
                }
                Ended::Cancelled => return,
            };
            Self::set(&status, to);
        });
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = Some((cancel, thread));
        Ok(bound)
    }
}
