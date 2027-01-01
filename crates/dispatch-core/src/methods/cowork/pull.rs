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

use super::pull_read::{FIELDS, Gate, Pull, host, merge_method, pull};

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
    /// The commit they saw, as `session.pull` gave it. Turning it on is
    /// refused when the branch has moved since.
    head: String,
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
pub(super) fn output(
    cmd: &mut Command,
    limit: Duration,
) -> Result<Result<String, String>, RpcError> {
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
pub(crate) fn gh(cwd: &str, args: &[&str]) -> Result<Result<String, String>, RpcError> {
    let shell = std::env::var("SHELL")
        .unwrap_or_else(|_| terminals::platform::program(terminals::platform::POSIX_SH));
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
    let last = said.trim().lines().last().unwrap_or("it failed");
    RpcError::new(
        ErrorKind::Unavailable,
        format!("gh: {}", last.trim_start_matches("gh: ")),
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

/// Whether `pull` is what the person agreed to. A commit pushed since they
/// looked is not; taking a merge back needs no such check.
fn agreed(pull: Option<Pull>, p: &AutoMergeParams) -> Result<Pull, RpcError> {
    let pull = pull
        .filter(|x| x.number == p.number && x.state == "open")
        .ok_or_else(|| RpcError::conflict("that is no longer this branch's open pull request"))?;
    if p.on && (pull.head.is_empty() || pull.head != p.head) {
        return Err(RpcError::conflict(
            "the pull request has new commits since you looked",
        ));
    }
    Ok(pull)
}

/// Turns auto-merge on. Unlike `gh pr merge --auto`, which merges at once
/// whatever GitHub does not hold back, this never merges: GitHub refuses it
/// for a pull request that could merge now. It checks the commit too, for a
/// push since `agreed` read it.
const TURN_ON: &str = "mutation($id: ID!, $head: GitObjectID!, $how: PullRequestMergeMethod!) \
    { enablePullRequestAutoMerge(input: \
    {pullRequestId: $id, expectedHeadOid: $head, mergeMethod: $how}) \
    { pullRequest { number } } }";

/// Runs `gh` with these arguments.
type Gh<'a> = &'a dyn Fn(&[&str]) -> Result<Result<String, String>, RpcError>;

fn read(gh: Gh<'_>, args: &[&str]) -> Result<Value, RpcError> {
    let text = gh(args)?.map_err(|e| refused(&e))?;
    serde_json::from_str(&text).map_err(|e| RpcError::internal(format!("read gh's answer: {e}")))
}

fn nothing_to_wait_for() -> RpcError {
    RpcError::conflict("GitHub would merge this without waiting for its checks")
        .hint("Mark a check as required for the base branch, in the repository's settings.")
}

/// Asks GitHub to merge `pull` once its checks pass, only where GitHub does
/// wait for one.
fn turn_on(gh: Gh<'_>, pull: &Pull) -> Result<(), RpcError> {
    let number = pull.number.to_string();
    if pull.gate != Gate::Held {
        return Err(nothing_to_wait_for());
    }
    // A review can hold it back too, and then no check has to pass.
    match gh(&["pr", "checks", &number, "--required", "--json", "name"])? {
        Ok(text) => {
            let required: Vec<Value> = serde_json::from_str(&text)
                .map_err(|e| RpcError::internal(format!("read gh's answer: {e}")))?;
            if required.is_empty() {
                return Err(nothing_to_wait_for());
            }
        }
        Err(said) if said.contains("no required checks") || said.contains("no checks") => {
            return Err(nothing_to_wait_for());
        }
        Err(said) => return Err(refused(&said)),
    }
    let id = read(gh, &["pr", "view", &number, "--json", "id"])?;
    let repo = read(gh, &["repo", "view", "--json", "viewerDefaultMergeMethod"])?;
    let how = merge_method(
        repo["viewerDefaultMergeMethod"]
            .as_str()
            .unwrap_or_default(),
    );
    gh(&[
        "api",
        "graphql",
        "--hostname",
        host(&pull.url).unwrap_or("github.com"),
        "-f",
        &format!("query={TURN_ON}"),
        "-f",
        &format!("id={}", id["id"].as_str().unwrap_or_default()),
        "-f",
        &format!("head={}", pull.head),
        "-f",
        &format!("how={how}"),
    ])?
    .map_err(|e| refused(&e))?;
    Ok(())
}

fn auto_merge(cwd: &str, p: &AutoMergeParams) -> Result<PullNow, RpcError> {
    let pull = agreed(now(cwd)?.pull, p)?;
    if p.on {
        turn_on(&|args| gh(cwd, args), &pull)?;
    } else {
        gh(
            cwd,
            &["pr", "merge", &pull.number.to_string(), "--disable-auto"],
        )?
        .map_err(|e| refused(&e))?;
    }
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
        "Ask GitHub to merge a session's pull request once its checks pass, or take that back. Refused where GitHub waits for no check, and never merges by itself.",
        |ctx, p: AutoMergeParams| {
            let cwd = at(ctx, &p.session)?;
            kernel::blocking(|| auto_merge(&cwd, &p))
        },
    ));
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_the_commit_the_person_saw_is_agreed_to() {
        let now = || {
            pull(
                &json!({ "number": 5, "state": "OPEN", "headRefOid": "new", "url": "https://x/5" }),
            )
        };
        let asks = |number, head: &str, on| AutoMergeParams {
            session: "s".into(),
            number,
            head: head.into(),
            on,
        };
        assert!(agreed(now(), &asks(5, "new", true)).is_ok());
        assert!(
            agreed(now(), &asks(5, "old", false)).is_ok(),
            "taking it back"
        );
        for bad in [
            asks(5, "old", true),
            asks(5, "", true),
            asks(6, "new", true),
        ] {
            let e = agreed(now(), &bad).unwrap_err();
            assert_eq!(e.kind, ErrorKind::Conflict, "{bad:?}");
        }
        assert!(agreed(None, &asks(5, "new", true)).is_err());
    }

    /// What `turn_on` answers and every command it ran, for a pull request
    /// GitHub holds back or not, and what `gh pr checks --required` says.
    fn turned_on(held: bool, required: Result<&str, &str>) -> (Result<(), RpcError>, Vec<String>) {
        let status = if held { "BLOCKED" } else { "UNSTABLE" };
        let pull = pull(&json!({
            "number": 5, "state": "OPEN", "headRefOid": "abc", "mergeStateStatus": status,
            "url": "https://github.example/o/r/pull/5",
        }))
        .unwrap();
        let ran = std::cell::RefCell::new(Vec::new());
        let gh = |args: &[&str]| {
            ran.borrow_mut().push(args.join(" "));
            Ok(match args[..2] {
                ["pr", "checks"] => required.map(str::to_owned).map_err(str::to_owned),
                ["pr", "view"] => Ok(r#"{"id":"PR_1"}"#.to_owned()),
                ["repo", "view"] => Ok(r#"{"viewerDefaultMergeMethod":"SQUASH"}"#.to_owned()),
                _ => Ok("{}".to_owned()),
            })
        };
        let done = turn_on(&gh, &pull);
        (done, ran.into_inner())
    }

    #[test]
    fn a_pull_request_github_would_merge_now_is_refused_and_nothing_is_asked() {
        let some = Ok(r#"[{"name":"test"}]"#);
        let (done, ran) = turned_on(false, some);
        assert_eq!(done.unwrap_err().kind, ErrorKind::Conflict);
        assert!(ran.is_empty(), "{ran:?}");
        // Held back by a review alone: no check would be waited for.
        for none in [
            Ok("[]"),
            Err("no required checks reported on the 'x' branch"),
        ] {
            let (done, ran) = turned_on(true, none);
            assert_eq!(done.unwrap_err().kind, ErrorKind::Conflict, "{none:?}");
            assert_eq!(ran.len(), 1, "{ran:?}");
        }
    }

    #[test]
    fn waiting_for_checks_is_asked_of_github_without_a_command_that_can_merge() {
        let (done, ran) = turned_on(true, Ok(r#"[{"name":"test"}]"#));
        done.unwrap();
        let asked = ran.last().unwrap();
        for part in [
            "--hostname github.example",
            "enablePullRequestAutoMerge",
            "id=PR_1",
            "head=abc",
            "how=SQUASH",
        ] {
            assert!(asked.contains(part), "{part} in {asked}");
        }
        assert!(!ran.iter().any(|r| r.starts_with("pr merge")), "{ran:?}");
    }
}
