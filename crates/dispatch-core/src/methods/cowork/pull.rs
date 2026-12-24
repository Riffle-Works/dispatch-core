//! The pull request of a session's branch: its state and checks, and
//! asking GitHub to merge it once they pass. Read with the person's own `gh`
//! in the session's folder, so it needs no connection set up.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::pull_read::{FIELDS, Pull, merge_flag, pull};

const LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SessionParams {
    session: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AutoMergeParams {
    session: String,
    /// The pull request the person saw.
    number: u64,
    /// `false` takes it back.
    on: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct PullNow {
    /// The branch the folder is on; absent outside a git repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    /// Its pull request; absent when it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pull: Option<Pull>,
}

/// Reads a pipe to its end beside the program, so a full one never stops it.
fn drain(p: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = p {
            let _ = p.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    })
}

/// What a program printed, or its own words when it failed.
fn output(cmd: &mut Command, limit: Duration) -> Result<Result<String, String>, RpcError> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("start a program: {e}")))?;
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child
            .try_wait()
            .map_err(|e| RpcError::internal(e.to_string()))?
        {
            break s;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RpcError::new(
                ErrorKind::Unavailable,
                format!("GitHub did not answer in {}s", limit.as_secs()),
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let (out, err) = (
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default(),
    );
    Ok(if status.success() { Ok(out) } else { Err(err) })
}

/// `gh` with `args`, through a login shell: the core may have been started
/// by the app, whose PATH has no `gh`. Each argument is passed as itself,
/// never as shell text.
fn gh(cwd: &str, args: &[&str]) -> Result<Result<String, String>, RpcError> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    output(
        Command::new(shell)
            .args(["-lc", r#"exec gh "$@""#, "gh"])
            .args(args)
            .env("GH_PROMPT_DISABLED", "1")
            .current_dir(cwd),
        LIMIT,
    )
}

fn branch(cwd: &str) -> Option<String> {
    let out = Command::new("git")
        .args(["-C", cwd, "branch", "--show-current"])
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !name.is_empty()).then_some(name)
}

fn refused(said: &str) -> RpcError {
    let said = said.trim();
    RpcError::new(
        ErrorKind::Unavailable,
        format!("gh: {}", said.lines().last().unwrap_or("it failed")),
    )
}

fn now(cwd: &str) -> Result<PullNow, RpcError> {
    if !Path::new(cwd).is_dir() {
        return Err(RpcError::not_found("the session's folder is gone"));
    }
    let Some(branch) = branch(cwd) else {
        return Ok(PullNow {
            branch: None,
            pull: None,
        });
    };
    let found = match gh(cwd, &["pr", "view", "--json", FIELDS])? {
        Ok(text) => {
            let v: Value = serde_json::from_str(&text)
                .map_err(|e| RpcError::internal(format!("read gh's answer: {e}")))?;
            pull(&v)
        }
        // No pull request, or nowhere on GitHub to have one.
        Err(said)
            if said.contains("no pull requests found")
                || said.contains("no git remotes found")
                || said.contains("none of the git remotes") =>
        {
            None
        }
        Err(said) => return Err(refused(&said)),
    };
    Ok(PullNow {
        branch: Some(branch),
        pull: found,
    })
}

fn auto_merge(cwd: &str, p: &AutoMergeParams) -> Result<PullNow, RpcError> {
    let seen = now(cwd)?;
    let pull = seen
        .pull
        .filter(|x| x.number == p.number && x.state == "open")
        .ok_or_else(|| RpcError::conflict("that is no longer this branch's open pull request"))?;
    let number = pull.number.to_string();
    let done = if p.on {
        let repo = gh(cwd, &["repo", "view", "--json", "viewerDefaultMergeMethod"])?
            .map_err(|e| refused(&e))?;
        let repo: Value = serde_json::from_str(&repo).unwrap_or_default();
        let how = merge_flag(
            repo["viewerDefaultMergeMethod"]
                .as_str()
                .unwrap_or_default(),
        );
        // Only the commit the person saw: a later push is not theirs to have agreed to.
        gh(
            cwd,
            &[
                "pr",
                "merge",
                &number,
                "--auto",
                how,
                "--match-head-commit",
                &pull.head,
            ],
        )?
    } else {
        gh(cwd, &["pr", "merge", &number, "--disable-auto"])?
    };
    done.map_err(|e| refused(&e))?;
    now(cwd)
}

fn at(ctx: &Ctx<'_>, session: &str) -> Result<String, RpcError> {
    ctx.kernel.read(|c| super::folder(c, session))
}

pub(super) fn register(table: &mut MethodTable) {
    table.add(
        method(
            "session.pull",
            "The pull request of a session's branch, with its checks, read with your `gh`.",
            |ctx, p: SessionParams| {
                let cwd = at(ctx, &p.session)?;
                kernel::blocking(|| now(&cwd))
            },
        )
        .positional(&["session"]),
    );
    table.add(method(
        "session.pullAutoMerge",
        "Ask GitHub to merge a session's pull request once its checks pass, or take that back.",
        |ctx, p: AutoMergeParams| {
            let cwd = at(ctx, &p.session)?;
            kernel::blocking(|| auto_merge(&cwd, &p))
        },
    ));
}
