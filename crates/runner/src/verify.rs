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
use crate::verify_clock::Clock;

/// How often a running step looks at whether the machine is busy.
const BUSY_LOOK: Duration = Duration::from_secs(1);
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
    /// Stopped by its time limit: it did not fail, it ran out of time.
    pub timed_out: bool,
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

/// How many last lines, and earlier lines that name a failure, [`brief`]
/// keeps.
const BRIEF_TAIL: usize = 15;
const BRIEF_MARKED: usize = 20;

/// An [`excerpt`] cut down to what names the failure, for a list of many: its
/// last lines and the earlier lines that name one, with how many were cut. A
/// passing test with `error` in its name is not one.
pub fn brief(kept: &str) -> String {
    let lines: Vec<&str> = kept.lines().collect();
    let start = lines.len().saturating_sub(BRIEF_TAIL);
    let mut marked = 0;
    let mut cut = 0;
    let mut out = Vec::new();
    let note = |out: &mut Vec<String>, cut: &mut usize| {
        if *cut > 0 {
            out.push(format!("({cut} lines cut)"));
            *cut = 0;
        }
    };
    for (i, line) in lines.iter().enumerate() {
        let fails = marked < BRIEF_MARKED && names_failure(line) && !line.contains("... ok");
        if i >= start || fails {
            note(&mut out, &mut cut);
            out.push((*line).to_owned());
            marked += usize::from(i < start);
            continue;
        }
        let before = line
            .strip_prefix('(')
            .and_then(|l| l.strip_suffix(" lines cut)"))
            .and_then(|n| n.parse::<usize>().ok());
        cut += before.unwrap_or(1);
    }
    out.join("\n")
}

/// Run one step with `sh -c` in `dir`, on a calm machine.
pub fn run_step(dir: &Path, step: &VerifyStep, timeout: Duration) -> Outcome {
    run_step_in(
        dir,
        step,
        timeout,
        &std::collections::BTreeMap::new(),
        &|| false,
    )
}

/// The same, with `env` added to the step's environment; time while `busy`
/// says the machine is busy does not count against `timeout`.
pub fn run_step_in(
    dir: &Path,
    step: &VerifyStep,
    timeout: Duration,
    env: &std::collections::BTreeMap<String, String>,
    busy: &dyn Fn() -> bool,
) -> Outcome {
    let cmd = step_command(dir, step, env);
    run_paced(cmd, &step.name, &step.command, timeout, busy)
}

/// What names a core or a session of it. A check never runs with them: a
/// core started from inside a run would otherwise hand that run's identity
/// to the project's own tests, which then speak to this core as it.
pub const SESSION_VARS: [&str; 6] = [
    "DISPATCH_SESSION_TOKEN",
    "DISPATCH_SESSION",
    "DISPATCH_CORE_HOME",
    "DISPATCH_RUN",
    "DISPATCH_IN_SESSION",
    "DISPATCH_TERMINAL",
];

/// The command that runs `step` in `dir`, with `env` added and
/// [`SESSION_VARS`] removed.
fn step_command(
    dir: &Path,
    step: &VerifyStep,
    env: &std::collections::BTreeMap<String, String>,
) -> Command {
    // Both streams into one pipe, in the order they were written.
    let mut cmd = Command::new(terminals::platform::POSIX_SH);
    cmd.arg("-c")
        .arg(format!("exec 2>&1; {}", step.command))
        .current_dir(dir);
    for name in SESSION_VARS {
        cmd.env_remove(name);
    }
    cmd.envs(env);
    cmd
}

/// Run `cmd` (its stdin closed, its stdout read) as the step `name`, shown
/// as `command`, stopping it after `timeout`.
pub fn run_command(cmd: Command, name: &str, command: &str, timeout: Duration) -> Outcome {
    run_paced(cmd, name, command, timeout, &|| false)
}

/// The same, counting against `timeout` only the time `busy` says the
/// machine was calm (see [`crate::verify_clock`]).
pub fn run_paced(
    mut cmd: Command,
    name: &str,
    command: &str,
    timeout: Duration,
    busy: &dyn Fn() -> bool,
) -> Outcome {
    let outcome = |ok, code, output: String| Outcome {
        name: name.to_owned(),
        command: command.to_owned(),
        ok,
        code,
        timed_out: false,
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
    let mut clock = Clock::new(timeout);
    let mut last = Instant::now();
    let mut looked = last;
    let mut busy_now = busy();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                let now = Instant::now();
                if now.duration_since(looked) >= BUSY_LOOK {
                    busy_now = busy();
                    looked = now;
                }
                if clock.pass(now.duration_since(last), busy_now) {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break None;
                }
                last = now;
                std::thread::sleep(Duration::from_millis(50));
            }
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

/// Run every step in order, each under its own limit, stopping at the first
/// that fails or times out.
pub fn run_all(
    dir: &Path,
    steps: &[VerifyStep],
    env: &std::collections::BTreeMap<String, String>,
    busy: &dyn Fn() -> bool,
) -> Vec<Outcome> {
    let mut out = Vec::new();
    for step in steps {
        let limit = crate::verify_clock::limit(step);
        let o = run_step_in(dir, step, limit, env, busy);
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
            timeout_minutes: None,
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
            &|| false,
        );
        assert_eq!(out.len(), 2);
        assert!(out[0].ok);
        assert_eq!((out[1].ok, out[1].code), (false, Some(3)));
        assert!(!out[1].timed_out);
        assert!(out[1].output.contains("bad"));
    }

    #[test]
    fn a_step_never_runs_as_the_core_or_a_session_of_it() {
        let env = [("SHARED".to_owned(), "yes".to_owned())].into();
        let cmd = step_command(&std::env::temp_dir(), &step("true"), &env);
        let envs: Vec<_> = cmd.get_envs().collect();
        for name in SESSION_VARS {
            assert!(
                envs.contains(&(std::ffi::OsStr::new(name), None)),
                "{name} is removed"
            );
        }
        assert!(envs.contains(&(
            std::ffi::OsStr::new("SHARED"),
            Some(std::ffi::OsStr::new("yes"))
        )));
        assert_eq!(
            SESSION_VARS,
            [
                "DISPATCH_SESSION_TOKEN",
                "DISPATCH_SESSION",
                "DISPATCH_CORE_HOME",
                "DISPATCH_RUN",
                "DISPATCH_IN_SESSION",
                "DISPATCH_TERMINAL",
            ]
        );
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
    fn the_brief_keeps_each_failure_the_end_and_how_much_was_cut() {
        let mut text = String::from("test a::early ... FAILED\n(1000 lines cut)\n");
        for n in 0..180 {
            let _ = writeln!(text, "test rpc::error_{n} ... ok");
        }
        text.push_str("thread 'x' panicked at a.rs:1\n");
        for n in 0..19 {
            let _ = writeln!(text, "line {n}");
        }
        text.push_str("test result: FAILED");
        let kept = brief(&text);
        let lines: Vec<&str> = kept.lines().collect();
        assert_eq!(
            lines[..5],
            [
                "test a::early ... FAILED",
                "(1180 lines cut)",
                "thread 'x' panicked at a.rs:1",
                "(5 lines cut)",
                "line 5"
            ]
        );
        assert_eq!(lines.last(), Some(&"test result: FAILED"));
        assert_eq!(brief("short\nerror"), "short\nerror", "short is whole");
        let many = "error: x\n".repeat(200);
        assert_eq!(brief(&many).lines().count(), BRIEF_MARKED + 1 + BRIEF_TAIL);
    }

    #[test]
    fn a_step_that_runs_too_long_is_stopped() {
        let o = run_step(
            &std::env::temp_dir(),
            &step("sleep 5"),
            Duration::from_millis(200),
        );
        assert!(!o.ok && o.code.is_none() && o.timed_out, "{o:?}");
        assert!(o.output.contains("timed out"), "{}", o.output);
    }

    /// A fake slow step: longer than its limit, but the machine is busy the
    /// whole time, so the limit never runs out and it finishes.
    #[test]
    fn a_slow_step_on_a_busy_machine_is_not_stopped() {
        let o = run_step_in(
            &std::env::temp_dir(),
            &step("sleep 1; echo done"),
            // Under the step's second, with room below the ceiling
            // (`CEILING_LIMITS` of it) for a slow start of `sh`.
            Duration::from_millis(900),
            &std::collections::BTreeMap::new(),
            &|| true,
        );
        assert!(o.ok && !o.timed_out, "{o:?}");
        assert!(o.output.contains("done"));
    }
}
