//! How a run's base stands against its upstream. When the project's base
//! tracks one, the runner fetches it first; a local base that is only behind
//! it is stale, so the run is cut from the fetched upstream instead. A local
//! base with commits the upstream lacks is kept. Offline, the fetch fails
//! and the run goes on from what is there, saying so.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::git::git;

/// The longest a fetch may take before the run goes on without it.
const FETCH_WAIT: Duration = Duration::from_secs(20);

/// A base's upstream, as seen at dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Upstream {
    /// Such as `origin/main`.
    pub name: String,
    /// Commits the upstream has that the local base does not.
    pub behind: u64,
    /// Commits the local base has that the upstream does not.
    pub ahead: u64,
    /// Why fetching it failed, when it did: then `behind` counts from what
    /// was fetched before.
    pub fetch_error: Option<String>,
    /// The run was cut from the upstream, not the local base, because the
    /// local base was only behind it.
    #[serde(default)]
    pub from_upstream: bool,
}

impl Upstream {
    /// What to tell a person, when there is anything: the base is behind,
    /// or its upstream could not be fetched.
    pub fn notice(&self, base: &str) -> Option<String> {
        let fetch = self
            .fetch_error
            .as_ref()
            .map(|e| format!("could not fetch {}: {e}", self.name));
        let commits = |n: u64| format!("{n} commit{}", if n == 1 { "" } else { "s" });
        let behind = (self.behind > 0).then(|| {
            if self.from_upstream {
                return format!(
                    "local {base} is {} behind {}; the run starts from {}",
                    commits(self.behind),
                    self.name,
                    self.name
                );
            }
            format!(
                "local {base} is {} behind {} and {} ahead of it; the run starts from \
                 local {base}, which has work {} lacks",
                commits(self.behind),
                self.name,
                commits(self.ahead),
                self.name
            )
        });
        match (fetch, behind) {
            (None, None) => None,
            (Some(f), None) => Some(f),
            (None, Some(b)) => Some(b),
            (Some(f), Some(b)) => Some(format!("{f}; {b}")),
        }
    }
}

/// The remote branch `branch` tracks, and its remote.
fn tracked(repo: &Path, branch: &str) -> Option<(String, String)> {
    let name = git(
        repo,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            &format!("{branch}@{{upstream}}"),
        ],
    )
    .ok()?;
    let remote = git(repo, &["config", &format!("branch.{branch}.remote")]).ok()?;
    Some((name, remote))
}

/// `branch`'s upstream, fetched first, and how `branch` stands against it:
/// the one it tracks, or `origin`'s branch of the same name when it tracks
/// none (a checkout made without `-u` is as stale as any). `None` when there
/// is neither.
pub fn check(repo: &Path, branch: &str) -> Option<Upstream> {
    let on = tracked(repo, branch).or_else(|| {
        git(repo, &["remote", "get-url", "origin"]).ok()?;
        Some((format!("origin/{branch}"), "origin".to_owned()))
    })?;
    against(repo, branch, on)
}

/// [`check`], only for a branch that tracks one.
pub fn check_tracked(repo: &Path, branch: &str) -> Option<Upstream> {
    against(repo, branch, tracked(repo, branch)?)
}

/// How `branch` stands against a remote branch, by name and remote, fetched
/// first.
fn against(repo: &Path, branch: &str, (name, remote): (String, String)) -> Option<Upstream> {
    let fetch_error = (remote != ".")
        .then(|| fetch(repo, &remote).err())
        .flatten();
    let counts = git(
        repo,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{branch}...{name}"),
        ],
    )
    .ok()?;
    let mut n = counts.split_whitespace().map(|c| c.parse().unwrap_or(0));
    let ahead = n.next().unwrap_or(0);
    let behind = n.next().unwrap_or(0);
    Some(Upstream {
        name,
        behind,
        ahead,
        fetch_error,
        from_upstream: cut_from_upstream(behind, ahead),
    })
}

/// Whether a run starts from the upstream: only when the local base is
/// behind it and has nothing of its own, so no local work is left out.
pub fn cut_from_upstream(behind: u64, ahead: u64) -> bool {
    behind > 0 && ahead == 0
}

/// `git fetch -q <remote>`, given up after [`FETCH_WAIT`].
fn fetch(repo: &Path, remote: &str) -> Result<(), String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["fetch", "-q", remote])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .spawn()
        .map_err(|e| format!("run git: {e}"))?;
    let deadline = Instant::now() + FETCH_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => {
                let out = child.wait_with_output().map_err(|e| e.to_string())?;
                let said = String::from_utf8_lossy(&out.stderr);
                return Err(said.lines().last().unwrap_or("git failed").trim().into());
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no answer in {}s", FETCH_WAIT.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(behind: u64, ahead: u64, fetch_error: Option<&str>) -> Upstream {
        Upstream {
            name: "origin/main".into(),
            behind,
            ahead,
            fetch_error: fetch_error.map(str::to_owned),
            from_upstream: cut_from_upstream(behind, ahead),
        }
    }

    #[test]
    fn a_base_says_when_it_is_behind_or_was_not_fetched() {
        assert_eq!(up(0, 0, None).notice("main"), None);
        let one = up(1, 0, None).notice("main").unwrap();
        assert_eq!(
            one,
            "local main is 1 commit behind origin/main; the run starts from origin/main"
        );
        let both = up(3, 0, Some("offline")).notice("main").unwrap();
        assert!(
            both.starts_with("could not fetch origin/main: offline; local main is 3 commits"),
            "{both}"
        );
        let split = up(2, 1, None).notice("main").unwrap();
        assert!(
            split.contains("2 commits behind origin/main and 1 commit ahead of it")
                && split.contains("starts from local main"),
            "{split}"
        );
    }
}
