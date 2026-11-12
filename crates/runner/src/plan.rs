//! A plan: a goal turned into a milestone and its tasks, each with the
//! files it declares and the tasks it waits on. A port of today's
//! `validatePlanProposal` (`orchestrator/planner.ts`): every field checked,
//! indices in range, no task waiting on itself, no cycle.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const PRIORITIES: &[&str] = &["urgent", "high", "medium", "low", "none"];
const RISKS: &[&str] = &["routine", "elevated", "critical"];

/// The milestone a plan creates its tasks under.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlannedMilestone {
    pub title: String,
    pub description: String,
}

/// One task of a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlannedTask {
    pub title: String,
    pub description: String,
    pub acceptance_criteria: Vec<String>,
    /// The tasks it waits on, by their place in `tasks`.
    pub blocked_by_indices: Vec<usize>,
    pub priority: String,
    pub writes: Option<Vec<String>>,
    pub risk: Option<String>,
}

/// A whole plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    pub milestone: Option<PlannedMilestone>,
    pub tasks: Vec<PlannedTask>,
}

fn bad(message: impl Into<String>) -> String {
    message.into()
}

fn texts(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn task(raw: &Value, i: usize, count: usize) -> Result<PlannedTask, String> {
    let t = raw
        .as_object()
        .ok_or_else(|| bad(format!("invalid proposal: tasks[{i}] must be an object")))?;
    let title = t
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            bad(format!(
                "invalid proposal: tasks[{i}].title must be a non-empty string"
            ))
        })?;
    let description = match t.get("description") {
        None => String::new(),
        Some(Value::String(d)) => d.clone(),
        Some(_) => {
            return Err(format!(
                "invalid proposal: tasks[{i}].description must be a string"
            ));
        }
    };
    let acceptance_criteria = t.get("acceptanceCriteria").and_then(texts).ok_or_else(|| {
        bad(format!(
            "invalid proposal: tasks[{i}].acceptanceCriteria must be a list of strings"
        ))
    })?;
    let raw_deps = t
        .get("blockedByIndices")
        .and_then(Value::as_array)
        .filter(|a| a.iter().all(|n| n.as_i64().is_some()))
        .ok_or_else(|| {
            bad(format!(
                "invalid proposal: tasks[{i}].blockedByIndices must be a list of integers"
            ))
        })?;
    let mut blocked_by_indices = Vec::new();
    for dep in raw_deps.iter().filter_map(Value::as_i64) {
        let Some(dep) = usize::try_from(dep).ok().filter(|d| *d < count) else {
            return Err(format!(
                "invalid proposal: tasks[{i}].blockedByIndices has an out-of-range index {dep}"
            ));
        };
        if dep == i {
            return Err(format!(
                "invalid proposal: tasks[{i}] cannot list itself in blockedByIndices"
            ));
        }
        if !blocked_by_indices.contains(&dep) {
            blocked_by_indices.push(dep);
        }
    }
    let priority = t
        .get("priority")
        .and_then(Value::as_str)
        .filter(|p| PRIORITIES.contains(p))
        .ok_or_else(|| {
            bad(format!(
                "invalid priority: {} (expected {})",
                t.get("priority")
                    .map_or("undefined".into(), crate::store::text_of),
                PRIORITIES.join("|")
            ))
        })?;
    let writes = match t.get("writes") {
        None | Some(Value::Null) => None,
        Some(w) => Some(texts(w).ok_or_else(|| {
            bad(format!(
                "invalid proposal: tasks[{i}].writes must be a list of strings"
            ))
        })?),
    };
    let risk = match t.get("risk") {
        None | Some(Value::Null) => None,
        Some(Value::String(r)) if RISKS.contains(&r.as_str()) => Some(r.clone()),
        Some(other) => {
            return Err(format!(
                "invalid risk: {} (expected {})",
                crate::store::text_of(other),
                RISKS.join("|")
            ));
        }
    };
    Ok(PlannedTask {
        title: title.to_owned(),
        description,
        acceptance_criteria,
        blocked_by_indices,
        priority: priority.to_owned(),
        writes,
        risk,
    })
}

/// Refuse a plan whose tasks wait on each other in a circle.
fn acyclic(tasks: &[PlannedTask]) -> Result<(), String> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Visiting,
        Done,
    }
    fn visit(i: usize, tasks: &[PlannedTask], marks: &mut [Mark]) -> Result<(), String> {
        match marks[i] {
            Mark::Done => return Ok(()),
            Mark::Visiting => {
                return Err("invalid proposal: blockedByIndices contains a cycle".into());
            }
            Mark::New => {}
        }
        marks[i] = Mark::Visiting;
        for dep in &tasks[i].blocked_by_indices {
            visit(*dep, tasks, marks)?;
        }
        marks[i] = Mark::Done;
        Ok(())
    }
    let mut marks = vec![Mark::New; tasks.len()];
    (0..tasks.len()).try_for_each(|i| visit(i, tasks, &mut marks))
}

/// Check a proposal as it arrived; the plan it holds, or why it is refused.
pub fn validate(value: &Value) -> Result<Proposal, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| bad("invalid proposal: expected an object"))?;
    let milestone = match obj.get("milestone") {
        None | Some(Value::Null) => None,
        Some(m) => {
            let m = m
                .as_object()
                .ok_or_else(|| bad("invalid proposal: milestone must be an object"))?;
            let title = m
                .get("title")
                .and_then(Value::as_str)
                .filter(|t| !t.trim().is_empty())
                .ok_or_else(|| {
                    bad("invalid proposal: milestone.title must be a non-empty string")
                })?;
            let description = m
                .get("description")
                .and_then(Value::as_str)
                .ok_or_else(|| bad("invalid proposal: milestone.description must be a string"))?;
            Some(PlannedMilestone {
                title: title.to_owned(),
                description: description.to_owned(),
            })
        }
    };
    let raw = obj
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("invalid proposal: tasks must be an array"))?;
    let tasks = raw
        .iter()
        .enumerate()
        .map(|(i, t)| task(t, i, raw.len()))
        .collect::<Result<Vec<_>, _>>()?;
    acyclic(&tasks)?;
    Ok(Proposal { milestone, tasks })
}

/// A planned task's body, in the sections task files use.
pub fn body(t: &PlannedTask) -> String {
    let mut parts = vec![format!("## Description\n\n{}\n", t.description.trim())];
    if !t.acceptance_criteria.is_empty() {
        let list: Vec<String> = t
            .acceptance_criteria
            .iter()
            .map(|c| format!("- {c}"))
            .collect();
        parts.push(format!("## Acceptance Criteria\n\n{}\n", list.join("\n")));
    }
    parts.join("\n")
}

/// Each task's wave: 0 for a task that waits on nothing, else one more
/// than the latest wave it waits on. Indices outside `blocked_by` are
/// ignored, so a task blocked by something outside the set is wave 0.
pub fn waves(blocked_by: &[Vec<usize>]) -> Vec<usize> {
    fn wave(i: usize, deps: &[Vec<usize>], memo: &mut [Option<usize>], depth: usize) -> usize {
        if let Some(w) = memo[i] {
            return w;
        }
        // A cycle (never from a validated plan) stops at the set's size.
        let w = if depth > deps.len() {
            0
        } else {
            deps[i]
                .iter()
                .filter(|d| **d < deps.len())
                .map(|d| wave(*d, deps, memo, depth + 1) + 1)
                .max()
                .unwrap_or(0)
        };
        memo[i] = Some(w);
        w
    }
    let mut memo = vec![None; blocked_by.len()];
    (0..blocked_by.len())
        .map(|i| wave(i, blocked_by, &mut memo, 0))
        .collect()
}
