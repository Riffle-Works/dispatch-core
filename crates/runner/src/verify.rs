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
/// How many of a step's last lines are kept.
const TAIL_LINES: usize = 200;
/// How many earlier lines that name a failure are kept beside them.
const MARKED_LINES: usize = 50;
/// How long a kept line may be.
const LINE_CHARS: usize = 240;

/// One step's outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub name: String,
    pub command: String,
    pub ok: bool,
    /// The exit code; `None` when it was killed or timed out.
    pub code: Option<i32>,
    /// What is kept of what it printed, stdout and stderr together: see
    /// [`excerpt`].
    pub output: String,
}

/// Whether a line names a failure: a failed test, a panic or an error.
fn names_failure(line: &str) -> bool {
    line.contains("FAILED") || line.contains("panicked") || line.to_lowercase().contains("error")
}

fn clip(line: &str) -> String {
    match line.char_indices().nth(LINE_CHARS) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

/// What is kept of a step's output: its last lines, and the earlier lines
/// that name a failure, with how many lines were cut between them.
pub fn excerpt(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(TAIL_LINES);
    let mut out = Vec::new();
    let mut cut = 0;
    let mut marked = 0;
    for line in &lines[..start] {
        if marked < MARKED_LINES && names_failure(line) {
            if cut > 0 {
                out.push(format!("({cut} lines cut)"));
                cut = 0;
            }
            out.push(clip(line));
            marked += 1;
        } else {
            cut += 1;
        }
    }
    if cut > 0 {
        out.push(format!("({cut} lines cut)"));
    }
    out.extend(lines[start..].iter().map(|l| clip(l)));
    out.join("\n")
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
    // Both streams into one pipe, in the order they were written.
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(format!("exec 2>&1; {}", step.command))
        .current_dir(dir)
        .envs(env);
    run_command(cmd, &step.name, &step.command, timeout)
}

/// Run `cmd` (its stdin closed, its stdout read) as the step `name`, shown
/// as `command`, stopping it after `timeout`.
pub fn run_command(mut cmd: Command, name: &str, command: &str, timeout: Duration) -> Outcome {
    let outcome = |ok, code, output: String| Outcome {
        name: name.to_owned(),
        command: command.to_owned(),
        ok,
        code,
        output: excerpt(&output),
    };
    let spawned = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).spawn();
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
    fn the_excerpt_keeps_the_last_lines_and_earlier_failures() {
        let mut text = String::from("test a::early ... FAILED\nthread 'x' panicked at a.rs:1\n");
        for n in 0..300 {
            let _ = writeln!(text, "line {n}");
        }
        text.push_str("error: test failed");
        let kept = excerpt(&text);
        let lines: Vec<&str> = kept.lines().collect();
        assert_eq!(
            lines[..2],
            ["test a::early ... FAILED", "thread 'x' panicked at a.rs:1"]
        );
        assert_eq!(lines[2], "(101 lines cut)");
        assert_eq!(lines[3], "line 101");
        assert_eq!(lines.last(), Some(&"error: test failed"));
        assert_eq!(lines.len(), 3 + TAIL_LINES);
        assert_eq!(
            excerpt("short\nerror"),
            "short\nerror",
            "short output is whole"
        );
        let long = "x".repeat(LINE_CHARS * 2);
        assert_eq!(excerpt(&long).chars().count(), LINE_CHARS + 1);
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
