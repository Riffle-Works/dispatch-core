//! What goes in a morning brief, from what the core already knows: the
//! items of `overseer.attention`, the runs that landed, and work whose
//! holder went quiet. A task shows once, under what matters most about it.

use std::collections::{BTreeMap, BTreeSet};

use kernel::Kernel;
use kernel::rpc::RpcError;
use runner::model::{Run, RunState};

use super::brief::{Entry, Kind};
use super::brief_when::days_ago;
use super::flag::Waiting;
use super::names::Index;
use super::words::one_line;
use crate::methods::task::board::Board;

/// How long what a run said of its failure may be.
const REASON_CHARS: usize = 90;

/// What a brief is gathered for.
#[derive(Debug, Clone, Copy)]
pub struct Look<'a> {
    pub now_ms: i64,
    pub offset: i32,
    /// Since when a merge is this brief's to tell.
    pub night_ms: i64,
    /// The runs an earlier brief said had finished.
    pub told: &'a [String],
}

/// What was gathered, and the runs it says finished.
#[derive(Debug, Default)]
pub struct Gathered {
    pub entries: Vec<Entry>,
    pub told: Vec<String>,
}

/// A pull request as it stands, in a few words.
fn pull(run: &Run, n: u64) -> String {
    let ci = match run.pr.as_ref().and_then(|p| p.ci.as_deref()) {
        Some("success") => ", CI passed",
        Some("pending") => ", CI still running",
        _ => "",
    };
    let high = run
        .security
        .as_ref()
        .map_or(0, runner::security::SecurityReview::high);
    let security = match high {
        0 => String::new(),
        1 => ", 1 high security finding".into(),
        n => format!(", {n} high security findings"),
    };
    format!("PR #{n}{ci}{security}")
}

/// Which check failed, or that they did.
fn checks(run: Option<&Run>) -> String {
    let bad = run.and_then(|r| r.checks.iter().find(|c| !c.ok));
    match bad {
        Some(c) if c.timed_out => format!("Check timed out: {}", one_line(&c.name, 60)),
        Some(c) => format!("Check failed: {}", one_line(&c.name, 60)),
        None => "Checks failed".into(),
    }
}

/// What an item is to its person this morning, and how it stands. None for
/// what is not theirs to act on: an agent's task request is the Overseer's,
/// and comments on a pull request are its agent's to fix.
fn standing(w: &Waiting, run: Option<&Run>, look: &Look<'_>) -> Option<(Kind, String)> {
    let resting = run.is_none_or(|r| r.state.is_resting());
    let ci_failed = run
        .and_then(|r| r.pr.as_ref())
        .is_some_and(|p| p.ci.as_deref() == Some("failure"));
    Some(match w.kind.as_str() {
        "gate" => (Kind::Ask, "Waiting for your approval".into()),
        "question" => (Kind::Ask, "Asked you a question".into()),
        "proposal" => (Kind::Ask, "Suggested something, and waits for a yes".into()),
        "milestone-task" => (Kind::Ask, "Changed since you approved it".into()),
        "automation" => (Kind::Ask, "Waiting for your approval to run".into()),
        "connection" => (Kind::Ask, "Asks to reach one of your agents".into()),
        "departure" => (Kind::Ask, "Left your team".into()),
        "review" => (Kind::Ready, "Ready to merge".into()),
        // With an agent at work on it, it is not waiting for anyone.
        "pr" | "pr-moved" | "security" if resting => {
            let r = run?;
            match &r.pr {
                Some(p) if ci_failed => (
                    Kind::Failed,
                    format!("PR #{}, CI failed on GitHub", p.number),
                ),
                Some(p) => (Kind::Pr, pull(r, p.number)),
                None => (Kind::Ready, "Ready to merge".into()),
            }
        }
        "checks-failed" => (Kind::Failed, checks(run)),
        super::flag::UNFINISHED => (Kind::Stuck, "Stopped before it was done".into()),
        "failed" => {
            let why = run
                .and_then(|r| r.reason.as_deref())
                .map(|r| one_line(r, REASON_CHARS))
                .filter(|r| !r.is_empty());
            (
                Kind::Failed,
                why.map_or_else(|| "Failed".into(), |r| format!("Failed: {r}")),
            )
        }
        "interrupted" => (
            Kind::Stuck,
            "Stopped when Dispatch restarted, ready to resume".into(),
        ),
        "usage-limit" => {
            let resets = run
                .and_then(|r| r.failure)
                .and_then(|f| f.resets_at_ms)
                .filter(|at| *at > look.now_ms)
                .and_then(|at| runner::limit::resets_words(at, look.now_ms, Some(look.offset)));
            (
                Kind::Stuck,
                match resets {
                    Some(at) => format!("Out of usage, resets {at}"),
                    None => "Out of usage, ready to try again".into(),
                },
            )
        }
        "closed" if w.at_ms >= look.night_ms => {
            let n = run.and_then(|r| r.pr.as_ref()).map_or(0, |p| p.number);
            (Kind::Failed, format!("PR #{n} was closed without merging"))
        }
        "reported" if w.at_ms >= look.night_ms && !look.told.contains(&w.item) => {
            (Kind::Report, "Report ready to read".into())
        }
        _ => return None,
    })
}

/// What an item with no task of its own is called.
fn called(w: &Waiting) -> String {
    let names = w.names.as_ref();
    let label = names.and_then(|n| n.title.clone().or_else(|| n.label.clone()));
    match w.kind.as_str() {
        "proposal" => "The Overseer".into(),
        "connection" => w
            .connection
            .as_ref()
            .and_then(|c| c.who.clone())
            .unwrap_or_else(|| "A teammate".into()),
        "automation" => w
            .automation
            .as_ref()
            .map_or_else(|| "New automations".into(), |a| one_line(&a.name, 80)),
        "usage-limit" if w.run.is_none() => "The Overseer".into(),
        _ => label.unwrap_or_else(|| "An agent".into()),
    }
}

fn entry(w: &Waiting, run: Option<&Run>, look: &Look<'_>) -> Option<Entry> {
    let (kind, mut say) = standing(w, run, look)?;
    let days = days_ago(w.at_ms, look.now_ms, look.offset);
    if days >= 2 {
        let waiting = matches!(kind, Kind::Pr | Kind::Ready | Kind::Ask);
        say = if waiting {
            format!("{say}, waiting {days} days")
        } else {
            format!("{say}, {days} days ago")
        };
    }
    let names = w.names.as_ref();
    let title = names
        .and_then(|n| n.title.clone())
        .filter(|_| w.task.is_some())
        .unwrap_or_else(|| called(w));
    Some(Entry {
        kind,
        item: Some(w.item.clone()),
        project: w.project.clone(),
        task: w.task.clone(),
        run: w.run.clone(),
        key: names.and_then(|n| n.key.clone()),
        title,
        project_name: names.and_then(|n| n.project.clone()),
        pr: run.and_then(|r| r.pr.as_ref()).map(|p| p.number),
        say,
        at_ms: w.at_ms,
    })
}

/// Which of two entries on one task its person hears of: an answer an agent
/// waits for, then trouble, then a merge.
fn rank(kind: Kind) -> u8 {
    match kind {
        Kind::Ask => 0,
        Kind::Failed | Kind::Stuck => 1,
        Kind::Pr | Kind::Ready => 2,
        Kind::Merged | Kind::Report => 3,
    }
}

/// `entries`, each task once.
fn once(entries: Vec<Entry>) -> Vec<Entry> {
    let mut best: BTreeMap<(String, String), Entry> = BTreeMap::new();
    let mut out = Vec::new();
    for e in entries {
        let (Some(p), Some(t)) = (e.project.clone(), e.task.clone()) else {
            out.push(e);
            continue;
        };
        match best.get(&(p.clone(), t.clone())) {
            Some(had) if rank(had.kind) <= rank(e.kind) => {}
            _ => {
                best.insert((p, t), e);
            }
        }
    }
    out.extend(best.into_values());
    out
}

/// A run that merged since the night began.
fn merged(run: &Run, names: &Index) -> Entry {
    let task = names.tasks.get(&(run.project.clone(), run.task.clone()));
    let pr = run.pr.as_ref().map(|p| p.number);
    Entry {
        kind: Kind::Merged,
        item: None,
        project: Some(run.project.clone()),
        task: Some(run.task.clone()),
        run: Some(run.id.clone()),
        key: task.and_then(|t| t.key.clone()),
        title: task
            .map(|t| t.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "A task".into()),
        project_name: names.projects.get(&run.project).cloned(),
        pr,
        say: pr.map_or_else(|| "Merged".into(), |n| format!("PR #{n}")),
        at_ms: run.updated_at_ms,
    }
}

/// Claimed work whose holder went quiet. What a run waits on or how it
/// ended is in the items already.
fn quiet(kernel: &Kernel, board: &Board, now_ms: i64) -> Vec<Entry> {
    let ctx = kernel::methods::Ctx {
        caller: runner::operator(),
        kernel,
        stream: None,
    };
    // A board that cannot be read costs the brief this part, not the rest.
    let items = super::reads::stuck(board, &ctx)
        .map(|s| s.items)
        .unwrap_or_default();
    items
        .into_iter()
        .filter(|i| i.why == super::reads::STALLED)
        .map(|i| Entry {
            kind: Kind::Stuck,
            item: None,
            project: Some(i.project),
            task: Some(i.task),
            run: None,
            key: i.key,
            title: one_line(&i.title, 120),
            project_name: Some(i.project_name),
            pr: None,
            say: "Its agent went quiet".into(),
            at_ms: now_ms,
        })
        .collect()
}

/// Everything a brief at `look.now_ms` would say.
pub fn gather(kernel: &Kernel, board: &Board, look: &Look<'_>) -> Result<Gathered, RpcError> {
    let names = Index::load(kernel, board);
    let mut entries = kernel.read(|conn| {
        let mut out = Vec::new();
        for w in super::flag_api::named(conn, &names)? {
            let run = match &w.run {
                Some(id) => runner::store::get(conn, id)?,
                None => None,
            };
            out.extend(entry(&w, run.as_ref(), look));
        }
        let told: BTreeSet<&str> = look.told.iter().map(String::as_str).collect();
        for b in runner::store::briefs(conn)? {
            if b.unfinished || b.updated_at_ms < look.night_ms || told.contains(b.id.as_str()) {
                continue;
            }
            let Some(run) = runner::store::get(conn, &b.id)? else {
                continue;
            };
            if run.state == RunState::Landed && !runner::reported::finished(&run) {
                out.push(merged(&run, &names));
            }
        }
        Ok(out)
    })?;
    entries.extend(quiet(kernel, board, look.now_ms));
    let entries = once(entries);
    let told = entries
        .iter()
        .filter(|e| matches!(e.kind, Kind::Merged | Kind::Report))
        .filter_map(|e| e.run.clone())
        .collect();
    Ok(Gathered { entries, told })
}

#[cfg(test)]
#[path = "brief_gather_tests.rs"]
pub(super) mod tests;
