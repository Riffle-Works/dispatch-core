//! Verify: the project's own steps (`verifySteps` in its config), run in
//! the run's worktree. A step that fails blocks the merge, and what it
//! printed is kept as evidence on the task.

use std::fmt::Write as _;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::config::VerifyStep;

/// How long one step may run.
pub const STEP_TIMEOUT: Duration = Duration::from_mins(20);
/// How much of a step's output is kept.
const KEEP: usize = 4000;

/// One step's outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub name: String,
    pub command: String,
    pub ok: bool,
    /// The exit code; `None` when it was killed or timed out.
    pub code: Option<i32>,
    /// The end of what it printed, stdout and stderr together.
    pub output: String,
}

fn tail(text: &str) -> String {
    let count = text.chars().count();
    if count <= KEEP {
        return text.to_owned();
    }
    text.chars().skip(count - KEEP).collect()
}

/// Run one step with `sh -c` in `dir`.
pub fn run_step(dir: &Path, step: &VerifyStep, timeout: Duration) -> Outcome {
    run_step_in(dir, step, timeout, &std::collections::BTreeMap::new())
}

/// The same, with `env` added to the step's environment.
pub fn run_step_in(
    dir: &Path,
    step: &VerifyStep,
    timeout: Duration,
    env: &std::collections::BTreeMap<String, String>,
) -> Outcome {
    let outcome = |ok, code, output: String| Outcome {
        name: step.name.clone(),
        command: step.command.clone(),
        ok,
        code,
        output: tail(&output),
    };
    // Both streams into one pipe, in the order they were written.
    let spawned = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("exec 2>&1; {}", step.command))
        .current_dir(dir)
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => return outcome(false, None, format!("could not start: {err}")),
    };
    // Read into a shared buffer: a step's own children can hold the pipe
    // open after it is stopped, so the reader is never waited on then.
    let buffer = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut stdout = child.stdout.take();
    let sink = buffer.clone();
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Some(Ok(n @ 1..)) = stdout.as_mut().map(|o| o.read(&mut chunk)) {
            sink.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(&chunk[..n]);
        }
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break None,
        }
    };
    if status.is_some() {
        let _ = reader.join();
    }
    let mut output = String::from_utf8_lossy(
        &buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    if let Some(status) = status {
        return outcome(status.success(), status.code(), output);
    }
    let _ = write!(output, "\n(stopped after {}s)", timeout.as_secs());
    outcome(false, None, output)
}

/// Run every step in order, stopping at the first that fails.
pub fn run_all(
    dir: &Path,
    steps: &[VerifyStep],
    env: &std::collections::BTreeMap<String, String>,
) -> Vec<Outcome> {
    let mut out = Vec::new();
    for step in steps {
        let o = run_step_in(dir, step, STEP_TIMEOUT, env);
        let ok = o.ok;
        out.push(o);
        if !ok {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(command: &str) -> VerifyStep {
        VerifyStep {
            name: "s".into(),
            command: command.into(),
        }
    }

    #[test]
    fn a_failing_step_stops_the_rest_and_keeps_its_output() {
        let dir = std::env::temp_dir();
        let out = run_all(
            &dir,
            &[
                step("echo fine; test \"$SHARED\" = yes"),
                step("echo bad >&2; exit 3"),
                step("true"),
            ],
            &[("SHARED".to_owned(), "yes".to_owned())].into(),
        );
        assert_eq!(out.len(), 2);
        assert!(out[0].ok);
        assert_eq!((out[1].ok, out[1].code), (false, Some(3)));
        assert!(out[1].output.contains("bad"));
    }

    #[test]
    fn a_step_that_runs_too_long_is_stopped() {
        let o = run_step(
            &std::env::temp_dir(),
            &step("sleep 5"),
            Duration::from_millis(200),
        );
        assert!(!o.ok && o.code.is_none() && o.output.contains("stopped"));
    }
}
