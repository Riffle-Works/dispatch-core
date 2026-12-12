//! Driving each kind of agent through one phase.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use kernel::rpc::RpcError;
use runner::model::Mode;
use runner::protocol::Out;
use serde_json::Value;

use super::host::{Host, Msg, spawn};

/// How long an agent may take to exit once its phase is over.
const EXIT_GRACE: Duration = Duration::from_secs(5);

fn mode(spec: &Value) -> Mode {
    serde_json::from_value(spec["mode"].clone()).unwrap_or(Mode::Manual)
}

fn string(spec: &Value, key: &str) -> String {
    spec[key].as_str().unwrap_or_default().to_owned()
}

/// The model: a conversation's own, or the run's.
fn model(spec: &Value) -> Option<String> {
    spec["model"]
        .as_str()
        .or_else(|| spec["run"]["model"].as_str())
        .map(str::to_owned)
}

/// Where the agent works: a conversation's folder, or the run's worktree.
fn cwd(spec: &Value) -> String {
    spec["cwd"]
        .as_str()
        .or_else(|| spec["run"]["worktree"]["path"].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn is_review(spec: &Value) -> bool {
    spec["phase"] == "review"
}

/// Let the agent exit, and make sure it has.
fn end(mut child: Child, stdin: Option<ChildStdin>) {
    drop(stdin);
    let started = Instant::now();
    while started.elapsed() < EXIT_GRACE {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Feed the agent's lines through `parse` until the phase is over.
fn pump(
    host: &mut Host,
    mut child: Child,
    stdin: ChildStdin,
    tx: &mpsc::Sender<Msg>,
    rx: &mpsc::Receiver<Msg>,
    mut parse: impl FnMut(&str) -> Vec<Out>,
) -> Result<(), RpcError> {
    let mut stdin = Some(stdin);
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Line(line) => {
                for out in parse(&line) {
                    if host.handle(out, tx)?.is_some() {
                        end(child, stdin);
                        return Ok(());
                    }
                }
            }
            Msg::Write(line) => {
                if let Some(pipe) = stdin.as_mut() {
                    let _ = writeln!(pipe, "{line}").and_then(|()| pipe.flush());
                }
            }
            Msg::Closed => break,
        }
    }
    let code = child.wait().ok().and_then(|s| s.code());
    let program = string(&host.spec, "program");
    host.finish(
        false,
        None,
        Some(&format!(
            "{program} exited (code {code:?}) before it finished"
        )),
    )
}

/// Claude Code: `claude -p`, stream-json both ways.
pub fn claude(host: &mut Host) -> Result<(), RpcError> {
    let spec = host.spec.clone();
    let program = string(&spec, "program");
    let resume = spec["resume"].as_str().map(str::to_owned);
    let model = model(&spec);
    let skills: Vec<String> = serde_json::from_value(spec["skills"].clone()).unwrap_or_default();
    let argv = runner::claude::argv(&runner::claude::Start {
        program: &program,
        exe: &host.exe,
        mode: mode(&spec),
        resume: resume.as_deref(),
        model: model.as_deref(),
        review: is_review(&spec),
        // The Overseer's turn spec names its conversation; a run's never does.
        overseer: spec.get("conversation").is_some(),
        plugins: &skills,
    });
    let (child, mut stdin, tx, rx) = spawn(&argv, &spec["env"])?;
    let opening = runner::claude::opening(spec["prompt"].as_str().unwrap_or_default());
    writeln!(stdin, "{opening}")
        .and_then(|()| stdin.flush())
        .map_err(|err| RpcError::internal(format!("write to {program}: {err}")))?;
    pump(host, child, stdin, &tx, &rx, runner::claude::parse)
}

/// Codex: `codex app-server`, JSON-RPC over stdio.
pub fn codex(host: &mut Host) -> Result<(), RpcError> {
    let spec = host.spec.clone();
    let program = string(&spec, "program");
    let mut codex = runner::codex::Codex::new(runner::codex::Start {
        cwd: cwd(&spec),
        exe: host.exe.clone(),
        mode: mode(&spec),
        prompt: string(&spec, "prompt"),
        resume: spec["resume"].as_str().map(str::to_owned),
        model: model(&spec),
        review: is_review(&spec),
        forward: runner::codex::MCP_ENV
            .iter()
            .filter(|name| std::env::var_os(name).is_some())
            .map(|name| (*name).to_owned())
            .collect(),
    });
    let (child, stdin, tx, rx) = spawn(&runner::codex::argv(&program), &spec["env"])?;
    for out in codex.begin() {
        host.handle(out, &tx)?;
    }
    // Codex states no caps of its own; the core stops the run from what is
    // reported.
    pump(host, child, stdin, &tx, &rx, |line| codex.on_line(line))
}

/// Any other agent: run its one-shot form and report what it printed.
pub fn one_shot(host: &mut Host) -> Result<(), RpcError> {
    let spec = host.spec.clone();
    let template: Vec<String> =
        serde_json::from_value(spec["template"].clone()).unwrap_or_default();
    let argv =
        runner::agents::one_shot_argv(&template, spec["prompt"].as_str().unwrap_or_default());
    let Some(program) = argv.first() else {
        return host.finish(false, None, Some("the agent has no command"));
    };
    let mut cmd = Command::new(program);
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    for (k, v) in spec["env"].as_object().into_iter().flatten() {
        cmd.env(k, v.as_str().unwrap_or_default());
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => return host.finish(false, None, Some(&format!("start {program}: {err}"))),
    };
    let stdout = child.stdout.take().expect("stdout is piped");
    let mut said = Vec::new();
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if !line.trim().is_empty() {
            host.entry("assistant", &line)?;
            said.push(line);
        }
    }
    let status = child
        .wait()
        .map_err(|err| RpcError::internal(format!("wait for {program}: {err}")))?;
    let result = said.join("\n");
    if status.success() {
        host.finish(true, Some(&result), None)
    } else {
        host.finish(
            false,
            Some(&result),
            Some(&format!("{program} exited with code {:?}", status.code())),
        )
    }
}
