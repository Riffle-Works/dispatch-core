//! The Overseer grading what waits on it: one short model call per ask, in
//! a process of its own with no tools, no settings and nothing of the core
//! to reach. Whatever goes wrong (it is off, signed out, out of usage,
//! slow, or its answer is not the form), the person is asked instead.

use std::io::{Read, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kernel::Kernel;
use kernel::rpc::RpcError;
use serde_json::Value;

use super::judge::{self, Case};
use super::rules::{self, By, Mode, State};
use super::{arrive, store};
use crate::methods::overseer::grader::{self, Grader};
use crate::methods::task::board::random_hex;

/// How often the worker looks for asks to grade.
const LOOK: Duration = Duration::from_millis(500);
/// The longest one grade may take.
const LONGEST: Duration = Duration::from_secs(90);
/// The most of the grader's output that is read.
const OUTPUT_BYTES: u64 = 256 * 1024;

const SLOW: &str = "The Overseer did not get to it in time.";
const NO_GRADE: &str = "The Overseer gave no clear grade.";
const BUSY: &str = "The Overseer has graded enough from this teammate for the hour.";

/// Start the worker that has the Overseer grade asks, one at a time, and
/// lets go of asks nobody answered.
pub fn start(kernel: &Arc<Kernel>, operator: String, dir: std::path::PathBuf) {
    let kernel = Arc::downgrade(kernel);
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(LOOK);
            let Some(kernel) = kernel.upgrade() else {
                return;
            };
            if let Err(e) = tick(&kernel, &operator, &dir) {
                eprintln!("connections: {}", e.message);
            }
        }
    });
}

fn tick(kernel: &Kernel, operator: &str, dir: &Path) -> Result<(), RpcError> {
    let now = kernel::now_ms();
    let (asked, grading) = kernel.read(|db| {
        Ok((
            store::list(db, None, Some(State::Asked), usize::MAX)?,
            store::list(db, None, Some(State::Grading), usize::MAX)?,
        ))
    })?;
    for c in asked.iter().filter(|c| now - c.at_ms > rules::WAITS_MS) {
        kernel.write(|w| {
            // Answered since it was read: that answer stands.
            if store::get(w.conn(), &c.id)?.state != State::Asked {
                return Ok(());
            }
            arrive::deny(w, c, By::Limit, rules::NO_ANSWER).map(|_| ())
        })?;
    }
    // The oldest first; one a look, so a slow one never holds the store.
    if let Some(c) = grading.last() {
        grade(kernel, operator, dir, &c.id)?;
    }
    Ok(())
}

/// Grade one ask, and act on the grade if the ask is still as it was.
fn grade(kernel: &Kernel, operator: &str, dir: &Path, id: &str) -> Result<(), RpcError> {
    let now = kernel::now_ms();
    let (c, mail, policy, lately, who) = kernel.read(|db| {
        let c = store::get(db, id)?;
        let mail = store::held(db, id)?;
        let policy = store::policy(db, &c.team)?;
        let lately = store::lately(db, &c.device, now)?;
        Ok((c, mail, policy, lately, grader::pick(db)?))
    })?;
    let person = |why: &str| kernel.write(|w| pass_on(w, id, why));
    if now - c.at_ms > rules::GRADE_WAITS_MS {
        return person(SLOW);
    }
    if lately.grades > rules::GRADES_PER_HOUR {
        return person(BUSY);
    }
    // What joined since the first message is held to the same floor.
    if !mail.iter().all(judge::gradable) {
        return person("Part of it is long, hides characters or carries data.");
    }
    let grader = match who {
        Ok(grader) => grader,
        Err(why) => return person(why),
    };
    let mark = format!("{}{}", random_hex(), random_hex());
    let case = case(kernel, &c, &policy.rules, operator)?;
    let prompt = judge::prompt(&case, &mail, &mark);
    let (answer, usd) = match ask(&grader, dir, &prompt) {
        Ok(said) => said,
        Err(why) => return person(&why),
    };
    let grade = judge::read(&answer, &mark);
    kernel.write(|w| {
        let now = store::get(w.conn(), id)?;
        let more = store::held(w.conn(), id)?.len() != mail.len();
        store::graded(w.conn(), id, usd, more && now.state == State::Grading)?;
        if now.state != State::Grading {
            return Ok(()); // its person decided meanwhile
        }
        if store::policy(w.conn(), &now.team)?.mode != Mode::Overseer {
            return pass_on(w, id, "The team's setting changed while it was graded.");
        }
        if more {
            return Ok(()); // more came: grade it whole, next look
        }
        match &grade {
            Some(g) if rules::clean_yes(g) => {
                arrive::allow(w, operator, &now, By::Overseer, Some(&g.why)).map(|_| ())
            }
            Some(g) => pass_on(w, id, &g.why),
            None => pass_on(w, id, NO_GRADE),
        }
    })
}

/// Its person decides it after all.
fn pass_on(w: &mut kernel::Write<'_>, id: &str, why: &str) -> Result<(), RpcError> {
    let c = store::pass_on(w.conn(), id, why)?;
    arrive::changed(w, c)
}

fn case(
    kernel: &Kernel,
    c: &store::Connection,
    rules: &str,
    operator: &str,
) -> Result<Case, RpcError> {
    let reader = sessions::store::Reader {
        operator: operator.to_owned(),
    };
    kernel.read(|db| {
        let session = match c.to.rsplit_once('/') {
            Some((_, id)) => reader.get(db, id)?,
            None => None,
        };
        let project = crate::methods::project::all(db)?
            .into_iter()
            .find(|p| p.id == c.project)
            .map_or_else(|| c.project.clone(), |p| p.name);
        Ok(Case {
            who: c.who.clone().unwrap_or_else(|| "someone".into()),
            project,
            label: session.and_then(|s| s.label.or(s.purpose)),
            rules: rules.to_owned(),
        })
    })
}

/// Claude Code's arguments for a grade: one answer, no tools of any kind,
/// none of the person's settings, plugins or servers, nothing kept.
fn argv(model: Option<&str>) -> Vec<String> {
    let mut argv: Vec<String> = [
        "-p",
        "--output-format",
        "json",
        "--tools",
        "",
        "--strict-mcp-config",
        "--mcp-config",
        r#"{"mcpServers":{}}"#,
        "--setting-sources",
        "",
        "--permission-mode",
        "dontAsk",
        "--no-session-persistence",
        "--system-prompt",
        judge::SYSTEM,
    ]
    .iter()
    .map(|a| (*a).to_owned())
    .collect();
    if let Some(model) = model {
        argv.extend(["--model".into(), model.to_owned()]);
    }
    argv
}

/// Ask the grader. Answers what it said and what it cost, or why there is
/// no answer, in words for the person.
fn ask(grader: &Grader, dir: &Path, prompt: &str) -> Result<(String, f64), String> {
    let failed = |what: &str| format!("The Overseer could not grade it: {what}.");
    std::fs::create_dir_all(dir).map_err(|_| failed("it has no folder to run in"))?;
    let mut cmd = Command::new(&grader.program);
    // Nothing of the core's own: no session, token or home to reach it by.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("DISPATCH_") {
            cmd.env_remove(name);
        }
    }
    let mut child = cmd
        .args(argv(grader.model.as_deref()))
        .envs(&grader.env)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| failed("Claude Code did not start"))?;
    let mut stdin = child.stdin.take();
    let prompt = prompt.to_owned();
    // Written and read apart, so neither side waits on a full pipe.
    std::thread::spawn(move || {
        if let Some(stdin) = stdin.as_mut() {
            let _ = stdin.write_all(prompt.as_bytes());
        }
    });
    let stdout = child.stdout.take();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = String::new();
        if let Some(stdout) = stdout {
            let _ = stdout.take(OUTPUT_BYTES).read_to_string(&mut out);
        }
        let _ = tx.send(out);
    });
    let began = Instant::now();
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if began.elapsed() < LONGEST => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => break None,
        }
    };
    if ended.is_none() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(failed("it took too long"));
    }
    let out = rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| failed("it said nothing"))?;
    result(&out).map_err(failed)
}

/// Claude Code's one result: what it said and what it cost.
fn result(out: &str) -> Result<(String, f64), &'static str> {
    let v: Value = serde_json::from_str(out.trim()).map_err(|_| "its answer was not readable")?;
    let said = v["result"].as_str().unwrap_or_default();
    if v["is_error"] != false {
        return Err(
            if runner::protocol::signed_out(runner::model::Adapter::Claude, said).is_some() {
                "Claude Code needs signing in"
            } else {
                "Claude Code reported an error"
            },
        );
    }
    let usd = v["total_cost_usd"].as_f64().filter(|u| u.is_finite());
    Ok((said.to_owned(), usd.unwrap_or(0.0).max(0.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grader_has_nothing_to_act_with() {
        let argv = argv(Some("sonnet"));
        let after = |flag: &str| {
            argv.iter()
                .position(|a| a == flag)
                .map(|i| argv[i + 1].as_str())
        };
        assert_eq!(after("--tools"), Some(""));
        assert_eq!(after("--mcp-config"), Some(r#"{"mcpServers":{}}"#));
        assert!(argv.iter().any(|a| a == "--strict-mcp-config"));
        assert_eq!(after("--setting-sources"), Some(""));
        assert_eq!(after("--permission-mode"), Some("dontAsk"));
        assert_eq!(after("--model"), Some("sonnet"));
    }

    #[test]
    fn only_a_result_that_says_it_worked_is_read() {
        let ok = r#"{"type":"result","is_error":false,"result":"{}","total_cost_usd":0.01}"#;
        assert_eq!(result(ok), Ok(("{}".into(), 0.01)));
        assert!(result(r#"{"result":"{}"}"#).is_err(), "it must say so");
        assert_eq!(
            result(r#"{"is_error":true,"result":"Not logged in"}"#),
            Err("Claude Code needs signing in")
        );
        assert!(result("yes").is_err());
        assert!(result("").is_err());
    }
}
