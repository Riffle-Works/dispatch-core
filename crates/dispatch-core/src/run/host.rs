//! `dispatch-core run-host <run>`: the program in a run's terminal.
//!
//! It asks the core what to run (`run.hello`), starts the agent's CLI with
//! pipes, speaks its protocol, prints a readable transcript and the status
//! signal to the terminal, and reports to the core as the run's session.
//! It lives in a held terminal, so a core restart only pauses it.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;

use kernel::rpc::RpcError;
use runner::protocol::Out;
use serde_json::{Value, json};

use super::link::{Link, Verdict, decide};
use crate::paths::Paths;

/// What the main loop hears: a line from the agent, an answer to write to
/// it, or the agent's output closing.
pub(super) enum Msg {
    Line(String),
    Write(String),
    Closed,
}

/// The host's side of one phase.
pub(super) struct Host {
    pub link: Link,
    pub spec: Value,
    /// This terminal's id: entry keys are unique per phase with it.
    session: String,
    sent: u64,
    pub exe: String,
}

/// Print the status signal (OSC 7501) for whoever watches this terminal.
fn status(state: &str) {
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

    pub fn report(&mut self, params: &Value) -> Result<Option<String>, RpcError> {
        let answer = self.link.call("run.report", params)?;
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
            "run.finish",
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
            Out::Entry { kind, text } => self.entry(kind, &text)?,
            Out::Session(id) => self.report(&json!({ "agentSession": id }))?,
            Out::Usage {
                cost_usd,
                turns,
                tokens,
            } => self.report(&json!({ "costUsd": cost_usd, "turns": turns, "tokens": tokens }))?,
            Out::Send(line) => {
                let _ = writer.send(Msg::Write(line));
                None
            }
            Out::Ask { id, tool, input } => {
                Self::ask(id, tool, input, writer.clone());
                None
            }
            Out::Done { ok, result, error } => {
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

    /// A Codex approval: decide it on a thread of its own (a person may take
    /// days), then write the answer back.
    fn ask(id: Value, tool: String, input: Value, writer: mpsc::Sender<Msg>) {
        let Ok(paths) = Paths::from_env() else { return };
        std::thread::spawn(move || {
            let mut link = Link::new(paths);
            let verdict = decide(&mut link, &tool, &input, "approval", |q| {
                println!("[approval] waiting for a person: {q}");
            });
            let allow = matches!(verdict, Ok(Verdict::Allow | Verdict::Pass));
            println!(
                "[approval] {tool}: {}",
                if allow { "allowed" } else { "denied" }
            );
            let _ = writer.send(Msg::Write(runner::codex::Codex::answer(&id, allow)));
        });
    }
}

/// Start the agent with pipes; its lines arrive on the returned channel.
pub(super) fn spawn(
    argv: &[String],
    env: &Value,
) -> Result<(Child, ChildStdin, mpsc::Sender<Msg>, mpsc::Receiver<Msg>), RpcError> {
    let mut cmd = Command::new(&argv[0]);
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

/// Run the host for `run` until its phase is over.
pub fn run(paths: Paths, run: &str) -> Result<(), RpcError> {
    let mut link = Link::new(paths);
    let spec = link.call("run.hello", &json!({}))?;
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
    let exe = std::env::current_exe()
        .map_err(|err| RpcError::internal(format!("find this program: {err}")))?
        .to_string_lossy()
        .into_owned();
    let mut host = Host {
        link,
        spec,
        session: std::env::var("DISPATCH_TERMINAL").unwrap_or_else(|_| "host".into()),
        sent: 0,
        exe,
    };
    match host.spec["adapter"].as_str() {
        Some("claude") => super::drive::claude(&mut host),
        Some("codex") => super::drive::codex(&mut host),
        _ => super::drive::one_shot(&mut host),
    }
}
