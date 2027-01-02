//! `dispatch-core run-host <run>`: the program in a run's terminal.
//!
//! It asks the core what to run (`run.hello`), starts the agent's CLI with
//! pipes, speaks its protocol, prints a readable transcript and the status
//! signal to the terminal, and reports to the core as the run's session.
//! It lives in a held terminal, so a core restart only pauses it.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use kernel::rpc::RpcError;
use runner::protocol::Out;
use serde_json::{Value, json};

use super::link::{Link, Told, Verdict, decide};
use crate::paths::Paths;

/// What the main loop hears: a line from the agent, an answer to write to
/// it, or the agent's output closing.
pub(super) enum Msg {
    Line(String),
    Write(String),
    Closed,
}

/// The methods a host reports through: a run's, or the Overseer's.
pub(super) struct Methods {
    pub hello: &'static str,
    pub report: &'static str,
    pub finish: &'static str,
}

const RUN: Methods = Methods {
    hello: "run.hello",
    report: "run.report",
    finish: "run.finish",
};

const OVERSEER: Methods = Methods {
    hello: "overseer.hello",
    report: "overseer.report",
    finish: "overseer.finish",
};

/// How often the reply being written is reported, at most.
const TYPING_EVERY: Duration = Duration::from_millis(250);

/// How long a host keeps asking to be let in: its session is bound to the
/// run or conversation just after its terminal starts, which can take many
/// seconds on a loaded machine.
const BIND_WAIT: Duration = Duration::from_secs(60);

/// Ask `method` for this host's spec, retrying until the core has bound the
/// terminal's session or `BIND_WAIT` runs out.
fn hello(link: &mut Link, method: &str) -> Result<Value, RpcError> {
    let started = Instant::now();
    loop {
        match link.call(method, &json!({})) {
            Err(_) if started.elapsed() < BIND_WAIT => {
                std::thread::sleep(Duration::from_millis(100));
            }
            other => return other,
        }
    }
}

/// The host's side of one phase.
pub(super) struct Host {
    pub link: Link,
    pub spec: Value,
    methods: &'static Methods,
    /// This terminal's id: entry keys are unique per phase with it.
    pub session: String,
    sent: u64,
    pub exe: String,
    /// The reply being written now, and when it was last reported.
    typing: String,
    typed_at: Option<Instant>,
    /// The agent's spend as it last reported it, and as it stood when its
    /// last turn ended: a warm agent reports a running total, and each
    /// turn is told only its own share.
    cost_now: f64,
    cost_before: f64,
    /// Whether the agent has said or done anything, and whether a turn of
    /// its has ended, since this process started it.
    worked: bool,
    ended: bool,
    /// Whether this process resumed a Claude session.
    pub resumed: bool,
}

/// Whether a resumed Claude session's result is a leftover, not this turn's end:
/// the first of the process, empty, before the agent said or did anything.
/// A session that ended with work queued (a job's notice) answers that
/// first, and the turn it was sent goes on after it.
fn stray(ok: bool, result: Option<&str>, worked: bool, ended: bool) -> bool {
    ok && !worked && !ended && result.is_none_or(|r| r.trim().is_empty())
}

/// Print the status signal (OSC 7501) for whoever watches this terminal.
pub(super) fn status(state: &str) {
    print!("\x1b]7501;state={state}\x1b\\");
    let _ = std::io::stdout().flush();
}

impl Host {
    /// Print an entry and report it to the core. `Some(why)` when the run
    /// must stop now.
    pub fn entry(&mut self, kind: &str, text: &str) -> Result<Option<String>, RpcError> {
        println!("[{kind}] {text}");
        self.sent += 1;
        let key = format!("{}-{}", self.session, self.sent);
        self.report(&json!({ "entries": [{ "key": key, "kind": kind, "text": text }] }))
    }

    /// Tell the core which process the agent is, so a core that starts
    /// again after this host is gone stops it before resuming the run.
    /// The Overseer's turns are not resumed by pid.
    pub fn spawned(&mut self, pid: u32) -> Result<(), RpcError> {
        if self.methods.report == RUN.report {
            self.report(&json!({ "agentPid": pid, "hostPid": std::process::id() }))?;
        }
        Ok(())
    }

    pub fn report(&mut self, params: &Value) -> Result<Option<String>, RpcError> {
        let answer = self.link.call(self.methods.report, params)?;
        Ok(answer["stop"].as_str().map(str::to_owned))
    }

    pub fn finish(
        &mut self,
        ok: bool,
        result: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), RpcError> {
        status(if ok { "done" } else { "error" });
        if let Some(e) = error {
            println!("[error] {e}");
        }
        self.link.call(
            self.methods.finish,
            &json!({ "ok": ok, "result": result, "error": error }),
        )?;
        Ok(())
    }

    /// Handle what the agent said. `Some(done)` once the phase is over.
    pub fn handle(
        &mut self,
        out: Out,
        writer: &mpsc::Sender<Msg>,
    ) -> Result<Option<bool>, RpcError> {
        let stop = match out {
            Out::Entry { kind, text } => {
                if kind == "assistant" {
                    self.typing.clear();
                }
                self.worked |= kind != "system";
                self.entry(kind, &text)?
            }
            Out::Typing(more) => self.typed(more)?,
            Out::Session(id) => self.report(&json!({ "agentSession": id }))?,
            Out::Usage {
                cost_usd,
                turns,
                tokens,
                window,
            } => {
                let cost_usd = cost_usd.map(|total| {
                    self.cost_now = total;
                    (total - self.cost_before).max(0.0)
                });
                let mut used = json!({ "costUsd": cost_usd, "turns": turns, "tokens": tokens });
                // Only a conversation is compacted by it.
                if window.is_some() && self.methods.report == OVERSEER.report {
                    used["contextWindow"] = json!(window);
                }
                self.report(&used)?
            }
            Out::Send(line) => {
                let _ = writer.send(Msg::Write(line));
                None
            }
            Out::Ask { id, tool, input } => {
                Self::ask(id, tool, input, writer.clone());
                None
            }
            // A run has nothing of its own to be told again.
            Out::Compacted { .. } | Out::CompactFailed(_) | Out::Unheard
                if self.methods.report != OVERSEER.report =>
            {
                None
            }
            Out::Compacted { thread, turn } => self.compacted(thread, turn.as_deref(), writer)?,
            Out::CompactFailed(why) => {
                println!("[compact] failed: {why}");
                self.report(&json!({ "compactFailed": why }))?
            }
            Out::Unheard => self.report(&json!({ "unheard": true }))?,
            Out::Done { ok, result, error } => {
                if self.resumed && stray(ok, result.as_deref(), self.worked, self.ended) {
                    self.ended = true;
                    println!("[skipped] an empty result before the agent began");
                    return Ok(None);
                }
                self.ended = true;
                self.cost_before = self.cost_now;
                self.finish(ok, result.as_deref(), error.as_deref())?;
                return Ok(Some(ok));
            }
        };
        if let Some(why) = stop {
            status("error");
            println!("[stopped] {why}");
            return Ok(Some(false));
        }
        Ok(None)
    }

    /// The Overseer's agent compacted its context. Claude Code's hooks have
    /// told it what Dispatch keeps; a Codex `thread` is told here.
    fn compacted(
        &mut self,
        thread: Option<String>,
        turn: Option<&str>,
        writer: &mpsc::Sender<Msg>,
    ) -> Result<Option<String>, RpcError> {
        println!("[compact] the agent goes on from a summary");
        if let Some(thread) = thread {
            let state = self.link.call("overseer.compacted", &json!({}))?;
            if let Some(text) = state["text"].as_str() {
                let line = runner::codex::Codex::restate(&thread, turn, text);
                let _ = writer.send(Msg::Write(line));
            }
        }
        self.report(&json!({ "compacted": true }))
    }

    /// Count `usd` spent before the agent started as part of its first turn.
    pub fn spent_before(&mut self, usd: f64) {
        self.cost_before = -usd;
    }

    /// Add to the reply being written (`None` starts a new one), reporting
    /// it at most every [`TYPING_EVERY`]; its whole line follows anyway.
    fn typed(&mut self, more: Option<String>) -> Result<Option<String>, RpcError> {
        let Some(more) = more else {
            self.typing.clear();
            return Ok(None);
        };
        self.typing.push_str(&more);
        if self.typed_at.is_some_and(|at| at.elapsed() < TYPING_EVERY) {
            return Ok(None);
        }
        self.typed_at = Some(Instant::now());
        let text = self.typing.clone();
        self.report(&json!({ "typing": text }))
    }

    /// A Codex approval: decide it on a thread of its own (a person may take
    /// days), then write the answer back.
    fn ask(id: Value, tool: String, input: Value, writer: mpsc::Sender<Msg>) {
        let Ok(paths) = Paths::from_env() else { return };
        std::thread::spawn(move || {
            let mut link = Link::new(paths);
            let verdict = decide(&mut link, &tool, &input, "approval", Told::default(), |q| {
                println!("[approval] waiting for a person: {q}");
            });
            let allow = matches!(verdict, Ok(Verdict::Allow(_) | Verdict::Pass));
            println!(
                "[approval] {tool}: {}",
                if allow { "allowed" } else { "denied" }
            );
            let _ = writer.send(Msg::Write(runner::codex::Codex::answer(&id, &tool, allow)));
        });
    }
}

/// Start the agent with pipes; its lines arrive on the returned channel.
pub(super) fn spawn(
    argv: &[String],
    env: &Value,
) -> Result<(Child, ChildStdin, mpsc::Sender<Msg>, mpsc::Receiver<Msg>), RpcError> {
    let mut cmd = Command::new(terminals::platform::program(&argv[0]));
    cmd.args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    for (k, v) in env.as_object().into_iter().flatten() {
        cmd.env(k, v.as_str().unwrap_or_default());
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| RpcError::internal(format!("start {}: {err}", argv[0])))?;
    let stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    let (tx, rx) = mpsc::channel();
    let lines = tx.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if lines.send(Msg::Line(line)).is_err() {
                return;
            }
        }
        let _ = lines.send(Msg::Closed);
    });
    Ok((child, stdin, tx, rx))
}

fn this_program() -> Result<String, RpcError> {
    Ok(std::env::current_exe()
        .map_err(|err| RpcError::internal(format!("find this program: {err}")))?
        .to_string_lossy()
        .into_owned())
}

/// Drive the agent the spec names until the phase or turn is over.
fn drive(link: Link, spec: Value, methods: &'static Methods) -> Result<(), RpcError> {
    let mut host = Host {
        link,
        spec,
        methods,
        session: std::env::var("DISPATCH_TERMINAL").unwrap_or_else(|_| "host".into()),
        sent: 0,
        exe: this_program()?,
        typing: String::new(),
        typed_at: None,
        cost_now: 0.0,
        cost_before: 0.0,
        worked: false,
        ended: false,
        resumed: false,
    };
    match host.spec["adapter"].as_str() {
        Some("claude") => super::drive::claude(&mut host),
        Some("codex") => super::drive::codex(&mut host),
        _ => super::drive::one_shot(&mut host),
    }
}

/// Run the host for one turn of the Overseer conversation `id`.
pub fn overseer(paths: Paths, id: &str) -> Result<(), RpcError> {
    let mut link = Link::new(paths);
    let spec = hello(&mut link, OVERSEER.hello)?;
    if spec["conversation"]["id"] != id {
        return Err(RpcError::invalid_params(format!(
            "this terminal hosts {}, not {id}",
            spec["conversation"]["id"]
        )));
    }
    status("working");
    println!(
        "Dispatch Overseer {id}: {} (session {})",
        spec["conversation"]["agent"].as_str().unwrap_or("?"),
        spec["conversation"]["generation"]
    );
    drive(link, spec, &OVERSEER)
}

/// Run the host for `run` until its phase is over.
pub fn run(paths: Paths, run: &str) -> Result<(), RpcError> {
    let mut link = Link::new(paths);
    let spec = hello(&mut link, RUN.hello)?;
    if spec["run"]["id"] != run {
        return Err(RpcError::invalid_params(format!(
            "this terminal hosts {}, not {run}",
            spec["run"]["id"]
        )));
    }
    status("working");
    println!(
        "Dispatch run {run}: {} on task {} ({} phase)",
        spec["run"]["agent"].as_str().unwrap_or("?"),
        spec["run"]["task"].as_str().unwrap_or("?"),
        spec["phase"].as_str().unwrap_or("?")
    );
    drive(link, spec, &RUN)
}

#[cfg(test)]
mod tests {
    use super::stray;

    #[test]
    fn only_a_first_empty_result_before_any_work_is_a_leftover() {
        assert!(stray(true, None, false, false));
        assert!(stray(true, Some(" "), false, false));
        assert!(!stray(true, Some("Done."), false, false), "a reply ends it");
        assert!(!stray(true, None, true, false), "the agent worked");
        assert!(!stray(true, None, false, true), "only the first");
        assert!(!stray(false, None, false, false), "a failure ends it");
    }
}
