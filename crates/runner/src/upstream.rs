//! How a run's base stands against its upstream. Runs branch from the
//! project's local base; when that branch tracks one upstream, the runner
//! fetches it first and says how far behind the local base is, so a stale
//! checkout is seen rather than silently worked on. Offline, the fetch fails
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
}

impl Upstream {
    /// What to tell a person, when there is anything: the base is behind,
    /// or its upstream could not be fetched.
    pub fn notice(&self, base: &str) -> Option<String> {
        let fetch = self
            .fetch_error
            .as_ref()
            .map(|e| format!("could not fetch {}: {e}", self.name));
        let behind = (self.behind > 0).then(|| {
            format!(
                "local {base} is {} commit{} behind {}; the run starts from local {base} \
                 all the same (pull it to start from the latest)",
                self.behind,
                if self.behind == 1 { "" } else { "s" },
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

/// `branch`'s upstream, fetched first, and how `branch` stands against it.
/// `None` when it tracks none.
pub fn check(repo: &Path, branch: &str) -> Option<Upstream> {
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
    })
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

    fn up(behind: u64, fetch_error: Option<&str>) -> Upstream {
        Upstream {
            name: "origin/main".into(),
            behind,
            ahead: 0,
            fetch_error: fetch_error.map(str::to_owned),
        }
    }

    #[test]
    fn a_base_says_when_it_is_behind_or_was_not_fetched() {
        assert_eq!(up(0, None).notice("main"), None);
        let one = up(1, None).notice("main").unwrap();
        assert!(
            one.starts_with("local main is 1 commit behind origin/main;"),
            "{one}"
        );
        let both = up(3, Some("offline")).notice("main").unwrap();
        assert!(
            both.starts_with("could not fetch origin/main: offline; local main is 3 commits"),
            "{both}"
        );
    }
}
