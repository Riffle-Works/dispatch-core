//! What a merge or land proposal showed its person, bound to their yes: the
//! commit it would merge and its checks. A yes covers only that; once the
//! run's head or checks moved, the yes lapses and a fresh proposal asks.

use std::path::Path;

use kernel::Kernel;
use kernel::rpc::RpcError;
use serde::{Deserialize, Serialize};

use super::act::ActParams;
use super::words::one_line;

/// What the person was shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    /// The commit it merges: a run's head (its pull request's pushed
    /// commit when it has one), or a milestone branch's tip.
    pub head: String,
    /// Each check as `name: passed` or `name: failed`.
    pub checks: Vec<String>,
}

/// What a merge or land would merge now; none for other actions.
pub fn bind(kernel: &Kernel, p: &ActParams) -> Result<Option<Shown>, RpcError> {
    match p.kind.as_str() {
        "merge" => {
            let id = p.run.as_deref().unwrap_or_default();
            let run = kernel.read(|c| runner::store::find(c, id))?;
            let head = match &run.pr {
                Some(pull) => pull.pushed.clone(),
                None => runner::worktree::head(&run.worktree)?,
            };
            let checks = run
                .checks
                .iter()
                .map(|c| format!("{}: {}", c.name, if c.ok { "passed" } else { "failed" }))
                .collect();
            Ok(Some(Shown { head, checks }))
        }
        "land" => {
            let m = p.milestone.as_deref().unwrap_or_default();
            let project = kernel.read(|c| crate::methods::project::resolve(c, &p.project))?;
            let branch = runner::milestone::branch(m);
            // A branch not made yet reads as none: a later one is a change.
            let head = runner::git::git(
                Path::new(&project.path),
                &["rev-parse", "--verify", "--quiet", &branch],
            )
            .unwrap_or_else(|_| "none".into());
            Ok(Some(Shown {
                head,
                checks: Vec::new(),
            }))
        }
        _ => Ok(None),
    }
}

/// Whether what `p` was shown no longer holds.
pub fn lapsed(kernel: &Kernel, p: &ActParams) -> Result<bool, RpcError> {
    let Some(shown) = &p.shown else {
        return Ok(false);
    };
    Ok(bind(kernel, p)?.as_ref() != Some(shown))
}

/// What was shown, as the proposal says it.
pub fn words(shown: &Shown) -> String {
    let head: String = shown.head.chars().take(12).collect();
    let checks = if shown.checks.is_empty() {
        String::new()
    } else {
        let all: Vec<String> = shown.checks.iter().map(|c| one_line(c, 80)).collect();
        format!(" (checks: {})", all.join(", "))
    };
    format!(" at commit {}{checks}", one_line(&head, 12))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proposal_names_the_commit_and_checks_it_binds() {
        let shown = Shown {
            head: "0123456789abcdef".into(),
            checks: vec!["check: passed".into()],
        };
        assert_eq!(
            words(&shown),
            " at commit 0123456789ab (checks: check: passed)"
        );
    }
}
