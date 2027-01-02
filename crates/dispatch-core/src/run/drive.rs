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
    spec["phase"] == "review" || spec["phase"] == "security"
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

/// Feed the agent's lines through `parse` until the phase is over, then
/// let the agent go.
fn pump(
    host: &mut Host,
    child: Child,
    stdin: ChildStdin,
    tx: &mpsc::Sender<Msg>,
    rx: &mpsc::Receiver<Msg>,
    parse: impl FnMut(&str) -> Vec<Out>,
) -> Result<(), RpcError> {
    let mut child = child;
    let mut stdin = Some(stdin);
    pump_turn(host, &mut child, &mut stdin, tx, rx, parse)?;
    end(child, stdin);
    Ok(())
}

/// Feed the agent's lines through `parse` until this turn is over: `Some`
/// with how it came out, `None` when the agent exited first (reported).
fn pump_turn(
    host: &mut Host,
    child: &mut Child,
    stdin: &mut Option<ChildStdin>,
    tx: &mpsc::Sender<Msg>,
    rx: &mpsc::Receiver<Msg>,
    mut parse: impl FnMut(&str) -> Vec<Out>,
) -> Result<Option<bool>, RpcError> {
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Line(line) => {
                for out in parse(&line) {
                    if let Some(ok) = host.handle(out, tx)? {
                        return Ok(Some(ok));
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
    )?;
    Ok(None)
}

/// A turn's opening for Claude: the prompt, with the images `images` (an
/// Overseer's `[{ mime, path }]`) read from disk. One that cannot be read
/// is left out, and the words say so.
fn claude_opening(prompt: &str, images: &Value) -> String {
    use base64::Engine;
    use std::fmt::Write as _;
    let mut prompt = prompt.to_owned();
    let mut shown = Vec::new();
    for image in images.as_array().into_iter().flatten() {
        let path = image["path"].as_str().unwrap_or_default();
        match std::fs::read(path) {
            Ok(bytes) => shown.push(runner::claude::Image {
                mime: image["mime"].as_str().unwrap_or_default().to_owned(),
                base64: base64::engine::general_purpose::STANDARD.encode(bytes),
            }),
            Err(err) => {
                let _ = write!(prompt, "\n[Dispatch could not show you {path}: {err}]");
            }
        }
    }
    runner::claude::opening_with(&prompt, &shown)
}

/// How long an Overseer's agent waits, running, for its next turn.
const WARM_MS: u64 = 600_000;

/// The Overseer's turns: after each one that went well, keep the agent
/// running and ask the core for the next (`overseer.next`), so the next
/// message skips a cold start and finds its context warm.
fn overseer_turns(
    host: &mut Host,
    mut child: Child,
    stdin: ChildStdin,
    tx: &mpsc::Sender<Msg>,
    rx: &mpsc::Receiver<Msg>,
) -> Result<(), RpcError> {
    let mut stdin = Some(stdin);
    let mut first = true;
    // The agent says it started at each turn; only the first is news.
    let parse = |line: &str, first: bool| {
        let mut out = runner::claude::parse(line);
        if !first && line.contains("\"init\"") {
            out.retain(|o| !matches!(o, Out::Entry { kind: "system", .. }));
        }
        out
    };
    while pump_turn(host, &mut child, &mut stdin, tx, rx, |l| parse(l, first))? == Some(true) {
        first = false;
        println!("[idle] the agent waits for the next message");
        let next = host.link.call(
            "overseer.next",
            &serde_json::json!({ "timeoutMs": WARM_MS }),
        );
        let Ok(next) = next else { break };
        let Some(prompt) = next["prompt"].as_str() else {
            break;
        };
        let Some(pipe) = stdin.as_mut() else { break };
        let opening = claude_opening(prompt, &next["images"]);
        if writeln!(pipe, "{opening}")
            .and_then(|()| pipe.flush())
            .is_err()
        {
            host.finish(false, None, Some("the agent stopped listening"))?;
            break;
        }
        super::host::status("working");
    }
    end(child, stdin);
    Ok(())
}

/// The person's MCP servers the spec gives this phase, by name.
fn servers(spec: &Value) -> serde_json::Map<String, Value> {
    spec["mcpServers"].as_object().cloned().unwrap_or_default()
}

/// A file of this session's that only this user reads; removed when dropped.
struct SessionFile(std::path::PathBuf);

impl SessionFile {
    fn write(host: &Host, extension: &str, contents: &str) -> Result<Self, RpcError> {
        let dir = crate::paths::Paths::from_env()?.dir.join("mcp");
        let path = dir.join(format!("{}.{extension}", host.session));
        crate::platform::make_private_dir(&dir)
            .and_then(|()| crate::platform::write_private_file(&path, contents.as_bytes()))
            .map_err(|err| RpcError::internal(format!("write {}: {err}", path.display())))?;
        Ok(SessionFile(path))
    }

    /// The servers as Claude Code's `--mcp-config` takes them; `None` when
    /// there are none.
    fn servers(
        host: &Host,
        servers: &serde_json::Map<String, Value>,
    ) -> Result<Option<Self>, RpcError> {
        if servers.is_empty() {
            return Ok(None);
        }
        let doc = serde_json::json!({ "mcpServers": servers }).to_string();
        Self::write(host, "json", &doc).map(Some)
    }

    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for SessionFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What makes each shell of a run's agent note itself, so what it leaves in
/// the background is found; nothing for a reviewer or the Overseer.
fn note_shell(host: &Host) -> String {
    let spec = &host.spec;
    if is_review(spec) || spec.get("conversation").is_some() {
        return String::new();
    }
    let run = spec["run"]["id"].as_str().unwrap_or_default();
    let file = crate::paths::Paths::from_env().ok().and_then(|p| {
        let slots = crate::slot::slots_in(p.dir.parent()?);
        runner::jobs::shells(&slots, run, &host.session)
    });
    match file {
        Some(f)
            if f.parent()
                .is_some_and(|d| std::fs::create_dir_all(d).is_ok()) =>
        {
            runner::jobs::note_shell(&f)
        }
        _ => String::new(),
    }
}

/// Claude Code: `claude -p`, stream-json both ways.
pub fn claude(host: &mut Host) -> Result<(), RpcError> {
    super::summarize::put_first(host);
    let spec = host.spec.clone();
    let program = string(&spec, "program");
    let resume = spec["resume"].as_str().map(str::to_owned);
    host.resumed = resume.is_some();
    let model = model(&spec);
    let skills: Vec<String> = serde_json::from_value(spec["skills"].clone()).unwrap_or_default();
    // Kept until the agent is gone: it reads one as it starts, and the
    // other before each command.
    let file = SessionFile::servers(host, &servers(&spec))?;
    let file_path = file.as_ref().map(SessionFile::path);
    let env = format!("{}{}", runner::claude::SHELL_ENV, note_shell(host));
    let shell_env = SessionFile::write(host, "sh", &env)?;
    let shell_env_path = shell_env.path();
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
        effort: spec["effort"].as_str(),
        servers: file_path.as_deref(),
        shell_env: Some(&shell_env_path),
    });
    let overseer = spec.get("conversation").is_some();
    let (child, mut stdin, tx, rx) = spawn(&argv, &spec["env"])?;
    host.spawned(child.id())?;
    let opening = claude_opening(spec["prompt"].as_str().unwrap_or_default(), &spec["images"]);
    writeln!(stdin, "{opening}")
        .and_then(|()| stdin.flush())
        .map_err(|err| RpcError::internal(format!("write to {program}: {err}")))?;
    if overseer {
        return overseer_turns(host, child, stdin, &tx, &rx);
    }
    pump(host, child, stdin, &tx, &rx, runner::claude::parse)
}

/// Codex: `codex app-server`, JSON-RPC over stdio.
pub fn codex(host: &mut Host) -> Result<(), RpcError> {
    super::summarize::put_first(host);
    let spec = host.spec.clone();
    let program = string(&spec, "program");
    let mut codex = runner::codex::Codex::new(runner::codex::Start {
        cwd: cwd(&spec),
        exe: host.exe.clone(),
        mode: mode(&spec),
        prompt: string(&spec, "prompt"),
        images: spec["images"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| i["path"].as_str().map(str::to_owned))
            .collect(),
        resume: spec["resume"].as_str().map(str::to_owned),
        model: model(&spec),
        effort: spec["effort"].as_str().map(str::to_owned),
        review: is_review(&spec),
        compact_first: spec["compactFirst"] == true,
        compact_prompt: spec
            .get("conversation")
            .map(|_| super::overseer_hook::KEEP.to_owned()),
        forward: runner::codex::MCP_ENV
            .iter()
            .filter(|name| std::env::var_os(name).is_some())
            .map(|name| (*name).to_owned())
            .collect(),
        servers: servers(&spec),
    });
    let (child, stdin, tx, rx) = spawn(&runner::codex::argv(&program), &spec["env"])?;
    host.spawned(child.id())?;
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
    let mut cmd = Command::new(terminals::platform::program(program));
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
    host.spawned(child.id())?;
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
