//! One check command as a process: what it prints is kept, its time is
//! counted, and when it runs out of time or is no longer wanted it ends
//! with all it started.

use std::fmt::Write as _;
use std::io::{Read, Write as _};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use crate::verify::{Outcome, excerpt};
use crate::verify_clock::Clock;

/// How often a running step is looked at.
const LOOK: Duration = Duration::from_millis(50);
/// How often a running step looks at whether the machine is busy.
const BUSY_LOOK: Duration = Duration::from_secs(1);
/// How long a killed step is waited for. One the system cannot end is left
/// to it, so it never keeps its thread and its check slot.
const REAP: Duration = Duration::from_secs(5);

/// Run `cmd` (its stdin closed, its stdout read) as the step `name`, shown
/// as `command`, stopping it after `timeout`.
pub fn run_command(mut cmd: Command, name: &str, command: &str, timeout: Duration) -> Outcome {
    cmd.stdin(Stdio::null());
    run_paced(cmd, name, command, timeout, &|| false, &|| false)
}

/// End `child` and all it started. One that has `exited` is no longer
/// signalled by its pid, which may be another's by now: closing its stdin
/// ends what is left of a [`terminals::platform::tied_shell`].
fn end(child: &mut Child, exited: bool) {
    drop(child.stdin.take());
    if !exited {
        terminals::platform::signal_group(child.id(), terminals::frame::Signal::Kill);
        let _ = child.kill();
        let until = Instant::now() + REAP;
        while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Run `cmd`, its stdin as given, as the step `name`. Only the time `busy`
/// says the machine was calm counts against `timeout` (see
/// [`crate::verify_clock`]); once `halt` says so it is ended.
pub(crate) fn run_paced(
    mut cmd: Command,
    name: &str,
    command: &str,
    timeout: Duration,
    busy: &dyn Fn() -> bool,
    halt: &dyn Fn() -> bool,
) -> Outcome {
    let outcome = |ok, code, output: String| Outcome {
        name: name.to_owned(),
        command: command.to_owned(),
        ok,
        code,
        timed_out: false,
        output: excerpt(&output),
    };
    let spawned = cmd.stdout(Stdio::piped()).spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => return outcome(false, None, format!("could not start: {err}")),
    };
    // Read into a shared buffer: a step's own children can hold the pipe
    // open after it is stopped, so the reader is never waited on then.
    let buffer = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut stdout = child.stdout.take();
    let sink = buffer.clone();
    let (reading, read) = channel::<()>();
    std::thread::spawn(move || {
        // Dropped once every process that could print is gone.
        let _reading = reading;
        let mut chunk = [0u8; 8192];
        while let Some(Ok(n @ 1..)) = stdout.as_mut().map(|o| o.read(&mut chunk)) {
            sink.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(&chunk[..n]);
        }
    });
    let mut clock = Clock::new(timeout);
    let mut last = Instant::now();
    let mut looked = last;
    let mut busy_now = busy();
    let mut timed_out = false;
    let mut status = None;
    let done = loop {
        if status.is_none() {
            match child.try_wait() {
                Ok(now) => status = now,
                Err(_) => break false,
            }
        }
        // What it started can still print, under the same limit.
        if status.is_some() && read.recv_timeout(LOOK) != Err(RecvTimeoutError::Timeout) {
            break true;
        }
        if halt() {
            end(&mut child, status.is_some());
            break false;
        }
        let now = Instant::now();
        if now.duration_since(looked) >= BUSY_LOOK {
            busy_now = busy();
            looked = now;
        }
        if clock.pass(now.duration_since(last), busy_now) {
            end(&mut child, status.is_some());
            timed_out = true;
            break false;
        }
        last = now;
        if status.is_none() {
            std::thread::sleep(LOOK);
        }
    };
    if done && let Some(mut tie) = child.stdin.take() {
        let _ = tie.write_all(b"\n");
    }
    let mut output = String::from_utf8_lossy(
        &buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    if let Some(status) = status.filter(|_| done) {
        return outcome(status.success(), status.code(), output);
    }
    if !timed_out {
        return outcome(false, None, output);
    }
    let _ = write!(
        output,
        "\n(timed out: stopped after {}s of calm machine time, {}s in all; its limit is {}s)",
        clock.counted().as_secs(),
        clock.wall().as_secs(),
        timeout.as_secs()
    );
    Outcome {
        timed_out: true,
        ..outcome(false, None, output)
    }
}
