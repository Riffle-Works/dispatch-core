//! Setting up your own box over SSH: look at it, install the release build
//! there when it lacks this version, write the sign-ins, keep its core up,
//! and say how to reach it.

use kernel::rpc::{ErrorKind, RpcError};

use super::shell::{Cmd, Out, Shell, quote};
use super::signins::{ENV_FILE, Secret, ssh_script};
use super::{Setup, Step};

/// Where the program goes there, from its home, as `install.sh` puts it.
const BIN: &str = ".local/bin/dispatch-core";
/// The release installer, fed to `sh -s` there.
const INSTALLER: &str = include_str!("../../../../install.sh");
/// Finds the box's tools as its person's own terminal does. A command over
/// SSH gets a shorter PATH than a login: without `~/.local/bin`, where Claude
/// Code installs itself, and whatever their profile adds.
const TOOLS: &str = "p=$(\"${SHELL:-/bin/sh}\" -lc env 2>/dev/null </dev/null \
    | sed -n \"s/^PATH=//p\" | tail -n 1); \
    PATH=\"$HOME/.local/bin:$PATH${p:+:$p}\"; export PATH";
/// What the probe asks of the box.
const PROBE: &str = "echo \"os=$(uname -s)\"\necho \"arch=$(uname -m)\"\n\
    echo \"core=$(\"$HOME/.local/bin/dispatch-core\" --version 2>/dev/null)\"\n\
    for t in git claude codex gh; do command -v \"$t\" >/dev/null 2>&1 && echo \"has=$t\"; done\n\
    exit 0\n";

/// What the probe saw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Probe {
    pub os: String,
    pub arch: String,
    /// `dispatch-core --version` there, when it has one.
    pub core: Option<String>,
    /// Which of git, claude, codex and gh it has.
    pub has: Vec<String>,
}

pub fn parse_probe(stdout: &str) -> Probe {
    let mut p = Probe::default();
    for line in stdout.lines() {
        match line.split_once('=') {
            Some(("os", v)) => p.os = v.trim().into(),
            Some(("arch", v)) => p.arch = v.trim().into(),
            Some(("core", v)) if !v.trim().is_empty() => p.core = Some(v.trim().into()),
            Some(("has", v)) => p.has.push(v.trim().into()),
            _ => {}
        }
    }
    p
}

/// Whether a release build runs there: `None` when it does, else why not.
pub fn unsupported(p: &Probe) -> Option<String> {
    let os = matches!(p.os.as_str(), "Linux" | "Darwin");
    let arch = matches!(p.arch.as_str(), "x86_64" | "amd64" | "arm64" | "aarch64");
    (!os || !arch).then(|| {
        format!(
            "it is {} {}; releases are built for Linux and macOS on x86_64 or arm64",
            p.os, p.arch
        )
    })
}

/// `ssh` that never asks for a password: the core has no terminal to ask in.
fn ssh(host: &str) -> Cmd {
    Cmd::new(&[
        "ssh",
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=15",
        // A connection that died quietly (this machine slept, the network
        // changed) ends within a minute instead of hanging.
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
        "--",
        host,
    ])
}

/// Tells the core there whose it is: its OS user is `root` or `ubuntu`, and
/// tasks assigned to the person would not be theirs.
fn as_person(person: &str) -> String {
    let var = sessions::OPERATOR_VAR;
    format!("{var}={}; export {var}", quote(person))
}

/// The program that reaches the core there, with the sign-ins loaded first.
pub fn reach(host: &str, person: &str) -> Vec<String> {
    let me = as_person(person);
    let inner = format!(
        "{TOOLS}; {me}; [ -f \"$HOME/{ENV_FILE}\" ] && . \"$HOME/{ENV_FILE}\"; exec \"$HOME/{BIN}\" connect"
    );
    ssh(host).arg(format!("sh -c {}", quote(&inner))).argv
}

/// Asking the agent there for one word, with the sign-ins loaded.
pub fn agent_test(host: &str) -> Cmd {
    let inner = format!(
        "{TOOLS}; [ -f \"$HOME/{ENV_FILE}\" ] && . \"$HOME/{ENV_FILE}\"; claude -p 'Reply with the one word: ready'"
    );
    ssh(host).arg(format!("sh -c {}", quote(&inner)))
}

fn failed(step: &str, out: &Out, hint: &str) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, format!("{step}: {}", out.said())).hint(hint)
}

/// Every step for `host`, run in order with `shell`; stops at the first that fails.
pub fn setup(
    shell: &dyn Shell,
    host: &str,
    version: &str,
    secrets: &[Secret],
    person: &str,
) -> Result<Setup, RpcError> {
    super::check::host(host)?;
    let mut steps = Vec::new();
    let out = shell.run(&ssh(host).arg("sh -s").stdin(format!("{TOOLS}\n{PROBE}")));
    if !out.ok {
        return Err(failed(
            &format!("could not reach `{host}` over SSH"),
            &out,
            &format!(
                "Check that `ssh {host}` works from a terminal without a password (a key or an agent)."
            ),
        ));
    }
    let probe = parse_probe(&out.stdout);
    if let Some(why) = unsupported(&probe) {
        return Err(RpcError::conflict(format!(
            "`{host}` cannot run dispatch-core: {why}"
        )));
    }
    steps.push(Step::done(
        "reach",
        format!("{host} is {} {}", probe.os, probe.arch),
    ));
    let wanted = format!("dispatch-core {version}");
    let end = format!("\"$HOME/{BIN}\" core stop >/dev/null 2>&1 || true\n");
    if probe.core.as_deref() == Some(wanted.as_str()) {
        steps.push(Step::done("install", format!("{wanted} is already there")));
    } else {
        // A core of an older version still up there makes way for this one;
        // its agents keep running.
        let install = ssh(host)
            .arg(format!("env DISPATCH_VERSION=v{version} sh -s"))
            .stdin(format!("{INSTALLER}\n{end}"));
        let out = shell.run(&install);
        if !out.ok {
            return Err(failed(
                &format!("installing dispatch-core v{version} on `{host}` failed"),
                &out,
                "The box needs curl or wget and a way to reach github.com.",
            ));
        }
        steps.push(Step::done(
            "install",
            format!("installed {wanted} in ~/{BIN}"),
        ));
    }
    if !secrets.is_empty() {
        // Restart its core so it starts again with the sign-ins loaded.
        let script = format!("{}{end}", ssh_script(secrets));
        let out = shell.run(&ssh(host).arg("sh -s").stdin(script));
        if !out.ok {
            return Err(failed(
                "writing the sign-ins failed",
                &out,
                "Nothing was linked yet; run it again.",
            ));
        }
        let names: Vec<&str> = secrets.iter().map(|s| s.name).collect();
        steps.push(Step::done(
            "sign-ins",
            format!(
                "copied {} to ~/{ENV_FILE}, readable by you only",
                names.join(", ")
            ),
        ));
    }
    let mut notes = Vec::new();
    // After the sign-ins, so the service starts its core with them.
    let out = shell.run(&ssh(host).arg("sh -s").stdin(format!(
        "{TOOLS}\n{}\n{}",
        as_person(person),
        super::keep::SCRIPT
    )));
    match super::keep::read(&out, host) {
        Ok(step) => steps.push(step),
        Err(note) => notes.push(note),
    }
    let missing: Vec<&str> = ["git", "claude", "codex", "gh"]
        .into_iter()
        .filter(|t| !probe.has.iter().any(|h| h == t))
        .collect();
    if !missing.is_empty() {
        notes.push(format!(
            "`{host}` has no {}: runs there need them on its PATH.",
            missing.join(", ")
        ));
    }
    let has_claude = probe.has.iter().any(|h| h == "claude");
    Ok(Setup {
        reach: reach(host, person),
        steps,
        agent_test: has_claude.then(|| agent_test(host)),
        notes,
    })
}
