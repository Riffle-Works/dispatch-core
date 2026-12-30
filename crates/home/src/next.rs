//! What to work on next: ready, unblocked, unclaimed work, ranked.
//!
//! Ported from the old core's `graph.ts` (`dispatchableTasks`) and
//! `scoring.ts` (`rankTasks`). A task is a candidate when it is a plain task
//! (not a container, by kind or by having children), in an unstarted status,
//! not archived, not derived, and every blocker it names is done, in review
//! or landing (a blocker the board does not know does not block). The score
//! is the weighted mean of urgency, unblocking value and age; the old
//! readiness factor needs a judgment this core does not make yet, so it is
//! left out of the mean, exactly as the old code does with no readings.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::model::StatusModel;
use crate::rules::{Board, Task};

/// How much each factor counts. 0 turns a factor off.
#[derive(Debug, Clone, Copy)]
pub struct Weights {
    pub urgency: f64,
    pub unblocking: f64,
    pub age: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Weights {
            urgency: 1.0,
            unblocking: 0.6,
            age: 0.3,
        }
    }
}

/// The dependent count at which unblocking value reaches one half.
pub const UNBLOCKING_HALF_VALUE: f64 = 3.0;
/// Days of waiting at which the age factor saturates at 1.
pub const AGE_HORIZON_DAYS: f64 = 30.0;
const PRIORITY_LEVELS: [&str; 5] = ["urgent", "high", "medium", "low", "none"];

/// One factor's part of a score.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Factor {
    pub key: String,
    /// The factor's own reading, 0 to 1.
    pub value: f64,
    pub weight: f64,
    /// Its share of the score; the shares sum to the score.
    pub contribution: f64,
    pub detail: String,
}

/// A candidate and why it ranks where it does.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Ranked {
    pub id: String,
    pub title: String,
    pub score: f64,
    pub factors: Vec<Factor>,
}

fn text<'t>(task: &'t Task, field: &str) -> &'t str {
    task.value(field).and_then(Value::as_str).unwrap_or("")
}

fn texts<'t>(task: &'t Task, field: &str) -> Vec<&'t str> {
    task.value(field)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn is_set(task: &Task, field: &str) -> bool {
    task.value(field).is_some_and(|v| !v.is_null())
}

/// Whether a task only follows something else, such as the review of a pull
/// request, and is not work to hand out. A Slack message's task is work:
/// its origin says where it was reported.
fn derived(task: &Task) -> bool {
    is_set(task, "derivedFrom") && !text(task, "derivedFrom").starts_with("slack:")
}

fn priority_rank(task: &Task) -> usize {
    PRIORITY_LEVELS
        .iter()
        .position(|p| *p == text(task, "priority"))
        .unwrap_or(PRIORITY_LEVELS.len() - 1)
}

/// Parse an ISO time to milliseconds since the epoch.
fn parse_ms(raw: &str) -> Option<i64> {
    let t =
        time::OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok()
}

/// A count as a float, exactly (counts here are far below `u32::MAX`).
fn float(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Days between two times, to the second, never negative.
fn days_between(from_ms: i64, to_ms: i64) -> f64 {
    let seconds = (to_ms - from_ms).max(0) / 1000;
    f64::from(i32::try_from(seconds).unwrap_or(i32::MAX)) / 86_400.0
}

/// Ids some live task names as its parent.
fn parent_ids(board: &Board) -> BTreeSet<&str> {
    board
        .tasks
        .values()
        .filter(|t| !t.removed)
        .filter_map(|t| t.value("parent").and_then(Value::as_str))
        .collect()
}

/// Tasks that could be started now, before ranking: in the old code's order
/// (priority, then oldest).
pub fn dispatchable<'b>(board: &'b Board, model: &StatusModel) -> Vec<(&'b str, &'b Task)> {
    let parents = parent_ids(board);
    let mut out: Vec<(&str, &Task)> = board
        .tasks
        .iter()
        .filter(|(_, t)| !t.removed)
        .filter(|(id, t)| text(t, "kind") == "task" && !parents.contains(id.as_str()))
        .filter(|(_, t)| model.is_unstarted(text(t, "status")))
        .filter(|(_, t)| !is_set(t, "archivedAt") && !derived(t))
        .filter(|(_, t)| {
            texts(t, "blockedBy").iter().all(|dep| {
                board
                    .live(dep)
                    .is_none_or(|d| model.satisfies_dispatch(text(d, "status")))
            })
        })
        .map(|(id, t)| (id.as_str(), t))
        .collect();
    out.sort_by(|(a_id, a), (b_id, b)| {
        priority_rank(a)
            .cmp(&priority_rank(b))
            .then_with(|| text(a, "created").cmp(text(b, "created")))
            .then_with(|| a_id.cmp(b_id))
    });
    out
}

/// For each source, the live work downstream of it (`transitive`) and the
/// direct dependents it is the last unsatisfied blocker of (`frees`).
fn dependents(
    board: &Board,
    model: &StatusModel,
    sources: &[&str],
) -> HashMap<String, (usize, usize)> {
    let mut blocks: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut frees: HashMap<&str, usize> = HashMap::new();
    for (id, task) in board.tasks.iter().filter(|(_, t)| !t.removed) {
        let freed_work =
            text(task, "kind") == "task" && !derived(task) && !model.is_done(text(task, "status"));
        if !freed_work {
            continue;
        }
        let blockers: BTreeSet<&str> = texts(task, "blockedBy").into_iter().collect();
        for blocker in &blockers {
            blocks.entry(blocker).or_default().push(id);
        }
        let holding: Vec<&&str> = blockers
            .iter()
            .filter(|b| {
                board
                    .live(b)
                    .is_some_and(|d| !model.satisfies_dispatch(text(d, "status")))
            })
            .collect();
        if let [only] = holding.as_slice() {
            *frees.entry(only).or_default() += 1;
        }
    }
    sources
        .iter()
        .map(|source| {
            let mut seen = BTreeSet::new();
            let mut stack: Vec<&str> = blocks.get(source).cloned().unwrap_or_default();
            while let Some(next) = stack.pop() {
                if seen.insert(next) {
                    stack.extend(blocks.get(next).into_iter().flatten());
                }
            }
            (
                (*source).to_owned(),
                (seen.len(), frees.get(source).copied().unwrap_or(0)),
            )
        })
        .collect()
}

/// The candidates, highest score first, minus tasks someone has claimed.
pub fn rank(board: &Board, model: &StatusModel, weights: Weights, now_ms: i64) -> Vec<Ranked> {
    let candidates: Vec<(&str, &Task)> = dispatchable(board, model)
        .into_iter()
        .filter(|(id, _)| !board.claims.contains_key(*id))
        .collect();
    let ids: Vec<&str> = candidates.iter().map(|(id, _)| *id).collect();
    let counts = dependents(board, model, &ids);
    let clean = |w: f64| if w.is_finite() && w >= 0.0 { w } else { 0.0 };
    let (wu, wb, wa) = (
        clean(weights.urgency),
        clean(weights.unblocking),
        clean(weights.age),
    );
    let sum = wu + wb + wa;

    let mut ranked: Vec<(Ranked, String)> = candidates
        .iter()
        .map(|(id, task)| {
            let urgency = 1.0 - float(priority_rank(task)) / float(PRIORITY_LEVELS.len() - 1);
            let (transitive, freed) = counts.get(*id).copied().unwrap_or((0, 0));
            let unblocking = float(transitive) / (float(transitive) + UNBLOCKING_HALF_VALUE);
            let created = text(task, "created");
            let (age, age_detail) = match parse_ms(created) {
                Some(ms) => {
                    let days = days_between(ms, now_ms);
                    let shown = (days * 10.0).round() / 10.0;
                    (
                        (days / AGE_HORIZON_DAYS).min(1.0),
                        format!("waiting {shown}d of the {AGE_HORIZON_DAYS}d horizon"),
                    )
                }
                None => (0.0, "age unknown".to_owned()),
            };
            let unblock_detail = if transitive == 0 {
                "unblocks nothing".to_owned()
            } else {
                let plural = if transitive == 1 { "task" } else { "tasks" };
                format!("unblocks {freed} of {transitive} downstream {plural}")
            };
            let factor = |key: &str, value: f64, weight: f64, detail: String| Factor {
                key: key.to_owned(),
                value,
                weight,
                contribution: if sum == 0.0 {
                    0.0
                } else {
                    value * weight / sum
                },
                detail,
            };
            let factors = vec![
                factor(
                    "urgency",
                    urgency,
                    wu,
                    format!("priority: {}", text(task, "priority")),
                ),
                factor("unblocking", unblocking, wb, unblock_detail),
                factor("age", age, wa, age_detail),
            ];
            let score = factors.iter().map(|f| f.contribution).sum();
            let entry = Ranked {
                id: (*id).to_owned(),
                title: text(task, "title").to_owned(),
                score,
                factors,
            };
            (entry, created.to_owned())
        })
        .collect();
    // Oldest first, then id, keeps a tie (or all-zero weights) in one order.
    ranked.sort_by(|(a, a_created), (b, b_created)| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a_created.cmp(b_created))
            .then_with(|| a.id.cmp(&b.id))
    });
    ranked.into_iter().map(|(r, _)| r).collect()
}

/// Group candidates by id, for tests and callers that look one up.
pub fn by_id(ranked: &[Ranked]) -> BTreeMap<&str, &Ranked> {
    ranked.iter().map(|r| (r.id.as_str(), r)).collect()
}
