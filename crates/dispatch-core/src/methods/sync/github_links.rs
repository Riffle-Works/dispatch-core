//! GitHub on the sync pass beyond issues: pull requests and commits that
//! name a task's key link to it, its `pullRequest` mirrors the pull
//! request's state, checks and reviewers, and the project's
//! `githubAutomation` moves it as the pull request moves (J1–J3).
//!
//! What links and what moves is decided in `integrate::links`; this reads
//! GitHub and the board and writes the answers as the sync's own actor.

use std::collections::BTreeMap;

use home::model::StatusModel;
use integrate::engine::{Local, Summary};
use integrate::github::Github;
use integrate::http::Http;
use integrate::links::{self, Automation, Mention, Word};
use integrate::merge::Values;
use integrate::pr::PullRequest;
use serde_json::{Value, json};

use super::local::BoardLocal;

/// Closed pull requests read each pass, newest first.
const RECENT_CLOSED: usize = 30;
/// Commits on the default branch read each pass, newest first.
const RECENT_COMMITS: usize = 50;
/// The most of a commit's first line kept on the task.
const MAX_SUBJECT: usize = 200;

/// A numbered task as linking sees it.
struct Target {
    id: String,
    status: String,
    mirror: Value,
}

/// The numbered tasks of the board, by number.
fn targets(local: &mut BoardLocal<'_>) -> Result<BTreeMap<u64, Target>, String> {
    Ok(local
        .tasks()?
        .into_iter()
        .filter_map(|t| {
            let number = t.fields.get("number").and_then(Value::as_u64)?;
            let text = |k: &str| t.fields.get(k).and_then(Value::as_str).unwrap_or("");
            let target = Target {
                status: text("status").to_owned(),
                mirror: t.fields.get("pullRequest").cloned().unwrap_or(Value::Null),
                id: t.id,
            };
            Some((number, target))
        })
        .collect())
}

/// Which of a task's pull requests its `pullRequest` shows: an open one
/// (the newest), else the newest that closed, a merged one first.
fn primary<'p>(prs: &[(&'p PullRequest, Word)]) -> Option<(&'p PullRequest, Word)> {
    let rank = |p: &PullRequest| match links::state_of(p) {
        "merged" => 1,
        "closed" => 0,
        _ => 2,
    };
    prs.iter()
        .copied()
        .max_by_key(|(p, _)| (rank(p), if p.state == "open" { p.number } else { 0 }))
}

/// Link every open and lately closed pull request to the tasks it names,
/// and move them as `githubAutomation` says. Only trusted pull requests
/// count (`links::trusted`): an outsider's fork moves nothing.
pub(super) fn link_pulls<H: Http>(
    github: &Github<H>,
    local: &mut BoardLocal<'_>,
    key: &str,
    config: &Value,
    model: &StatusModel,
    s: &mut Summary,
) {
    let mut prs = match github.pulls("open") {
        Ok(p) => p,
        Err(e) => return s.errors.push(format!("pull requests: {e}")),
    };
    match github.recently_closed(RECENT_CLOSED) {
        Ok(p) => prs.extend(p),
        Err(e) => return s.errors.push(format!("closed pull requests: {e}")),
    }
    let targets = match targets(local) {
        Ok(t) => t,
        Err(e) => return s.errors.push(e),
    };
    let mut by_task: BTreeMap<u64, Vec<(&PullRequest, Word)>> = BTreeMap::new();
    for pr in prs.iter().filter(|p| links::trusted(p)) {
        for Mention { number, word } in links::mentions(pr, key) {
            if targets.contains_key(&number) {
                by_task.entry(number).or_default().push((pr, word));
            }
        }
    }
    let automation = Automation::from_config(config, model);
    for (number, list) in by_task {
        let (Some(target), Some((pr, word))) = (targets.get(&number), primary(&list)) else {
            continue;
        };
        let state = links::state_of(pr);
        let checks = if pr.state == "open" && !pr.head_sha.is_empty() {
            github.ci(&pr.head_sha).unwrap_or(None)
        } else {
            None
        };
        let mirror = links::mirror(pr, checks.as_deref());
        let last = (target.mirror["number"].as_u64() == Some(pr.number))
            .then(|| target.mirror["state"].as_str())
            .flatten();
        let mut fields = Values::new();
        if mirror != target.mirror {
            fields.insert("pullRequest".into(), mirror);
        }
        if let Some(status) =
            links::status_change(state, last, word, &target.status, &automation, model)
        {
            fields.insert("status".into(), Value::from(status));
        }
        if !fields.is_empty()
            && let Err(e) = local.set(&target.id, fields)
        {
            s.errors
                .push(format!("link #{} to {}: {e}", pr.number, target.id));
        }
    }
}

/// Link the latest commits on the default branch to the tasks they name,
/// each once, as a `ledger` record carrying the `commit`. A commit that says `fixes` closes its
/// task the first time it is seen, as a merge would.
pub(super) fn link_commits<H: Http>(
    github: &Github<H>,
    local: &mut BoardLocal<'_>,
    key: &str,
    config: &Value,
    model: &StatusModel,
    s: &mut Summary,
) {
    let commits = match github
        .default_branch()
        .and_then(|b| github.commits(&b, RECENT_COMMITS))
    {
        Ok(c) => c,
        Err(e) => return s.errors.push(format!("commits: {e}")),
    };
    let targets = match targets(local) {
        Ok(t) => t,
        Err(e) => return s.errors.push(e),
    };
    let seen = match local.board.read_replica(local.project, |log| {
        Ok(log
            .state()
            .tasks
            .iter()
            .flat_map(|(id, t)| {
                t.records
                    .iter()
                    .filter(|r| r.kind == "ledger")
                    .filter_map(|r| r.entry["commit"]["sha"].as_str())
                    .map(move |sha| (id.clone(), sha.to_owned()))
            })
            .collect::<std::collections::BTreeSet<_>>())
    }) {
        Ok(seen) => seen,
        Err(e) => return s.errors.push(e.message),
    };
    let automation = Automation::from_config(config, model);
    // Oldest first, so records read in the order the commits landed.
    for commit in commits.iter().rev() {
        let closing = links::worded(&commit.message, key);
        for number in links::keys_in(&commit.message, key) {
            let Some(target) = targets.get(&number) else {
                continue;
            };
            if seen.contains(&(target.id.clone(), commit.sha.clone())) {
                continue;
            }
            let subject: String = commit
                .message
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(MAX_SUBJECT)
                .collect();
            let short: String = commit.sha.chars().take(7).collect();
            let entry = json!({
                "text": format!("Commit {short} on the default branch names this task."),
                "by": "sync",
                "commit": {
                    "sha": commit.sha,
                    "url": commit.url,
                    "subject": subject,
                    "author": commit.author,
                    "untrusted": true,
                },
            });
            if let Err(e) = local.append(&target.id, "ledger", entry) {
                s.errors
                    .push(format!("commit {} on {}: {e}", commit.sha, target.id));
                continue;
            }
            let word = closing
                .iter()
                .find(|m| m.number == number)
                .map_or(Word::Refs, |m| m.word);
            if let Some(status) =
                links::status_change("merged", None, word, &target.status, &automation, model)
            {
                let fields = Values::from([("status".to_owned(), Value::from(status))]);
                if let Err(e) = local.set(&target.id, fields) {
                    s.errors.push(format!("close {}: {e}", target.id));
                }
            }
        }
    }
}
