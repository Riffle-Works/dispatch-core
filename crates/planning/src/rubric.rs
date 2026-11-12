//! The milestone rubric: a milestone is ready to be worked when it has a
//! target date, says what "done" means, sits in a project with a lead, and
//! has tasks. Allocation never skips past a milestone that fails it.

use std::sync::LazyLock;

use regex::Regex;
use schemars::JsonSchema;
use serde::Serialize;

use crate::index::{Item, Plan, count};
use crate::progress::progress_of;

/// One rubric item a milestone misses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Gap {
    NoTargetDate,
    NoDoneMeans,
    NoProjectLead,
    NoTasks,
}

impl Gap {
    /// The missing item alone, for "missing: target date, project lead".
    pub fn short(self) -> &'static str {
        match self {
            Gap::NoTargetDate => "target date",
            Gap::NoDoneMeans => "done means…",
            Gap::NoProjectLead => "project lead",
            Gap::NoTasks => "tasks",
        }
    }
}

/// How many rubric items there are.
const ITEMS: usize = 4;

/// A milestone's verdict.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Rubric {
    pub valid: bool,
    /// The share of items met, 0 to 1.
    pub score: f64,
    /// What is missing, in display order (date, done means, lead, tasks).
    pub gaps: Vec<Gap>,
    /// The milestone's "done means…" outcome, when its body states one.
    pub done_means: Option<String>,
}

/// "missing: done means…, project lead".
pub fn missing_line(gaps: &[Gap]) -> String {
    let words: Vec<&str> = gaps.iter().map(|g| g.short()).collect();
    format!("missing: {}", words.join(", "))
}

// A line that starts "Done means" and goes on to an outcome. Emphasis
// markers count as separators, so "**Done means:** shipped" reads "shipped".
static DONE_MEANS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[\s*_]*done means\b[\s:—–*_-]*([^\s:—–*_-].*)$").expect("a valid pattern")
});
// A leading list bullet, number, quote or heading marker.
static MARKDOWN_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:(?:[-*+]|\d+[.)])\s+|>\s*|#{1,6}\s+)*").expect("a valid pattern")
});

/// The first "Done means …" line of a body, without its markers.
pub fn done_means(body: &str) -> Option<String> {
    body.lines().find_map(|line| {
        let line = MARKDOWN_PREFIX.replace(line, "");
        let outcome = DONE_MEANS.captures(&line)?.get(1)?.as_str();
        let outcome = outcome.trim_end_matches(['*', '_', ' ', '\t']).trim();
        (!outcome.is_empty()).then(|| outcome.to_owned())
    })
}

/// The rubric of `milestone`. A milestone outside any project has no lead.
pub fn rubric(plan: &Plan, milestone: &Item) -> Rubric {
    let mut gaps = Vec::new();
    if milestone.due.is_none() {
        gaps.push(Gap::NoTargetDate);
    }
    let done_means = done_means(&milestone.body);
    if done_means.is_none() {
        gaps.push(Gap::NoDoneMeans);
    }
    let lead = milestone
        .project
        .as_deref()
        .and_then(|p| plan.get(p))
        .and_then(|p| p.assignee.as_ref());
    if lead.is_none() {
        gaps.push(Gap::NoProjectLead);
    }
    if progress_of(&plan.tasks_in(&milestone.id)).total == 0 {
        gaps.push(Gap::NoTasks);
    }
    let met = ITEMS - gaps.len();
    Rubric {
        valid: gaps.is_empty(),
        score: count(met) / count(ITEMS),
        gaps,
        done_means,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fixture::{plan, project_and_milestone};

    /// Ported from the old `resolveDoneMeans` table.
    #[test]
    fn done_means_is_read_from_the_body() {
        for (body, want) in [
            ("Done means: shipped", Some("shipped")),
            ("intro\n- **Done means:** all green", Some("all green")),
            (
                "## Done means — users can sign in",
                Some("users can sign in"),
            ),
            ("> done means _fast_", Some("fast")),
            ("1. Done means: x", Some("x")),
            ("Done means:", None),
            ("Done means —", None),
            ("Nothing here", None),
            ("Done meanspace: no", None),
        ] {
            assert_eq!(done_means(body).as_deref(), want, "{body:?}");
        }
    }

    #[test]
    fn a_complete_milestone_passes_every_item() {
        let mut tasks = project_and_milestone(5);
        tasks.push(json!({ "id": "t", "parent": "m" }));
        let plan = plan(&tasks);
        let r = rubric(&plan, plan.get("m").unwrap());
        assert!(r.valid);
        assert!((r.score - 1.0).abs() < f64::EPSILON);
        assert_eq!(r.done_means.as_deref(), Some("shipped to everyone"));
    }

    /// Gaps come out in display order and the score counts what is met.
    #[test]
    fn gaps_are_listed_in_order() {
        let plan = plan(&[
            json!({ "id": "p", "kind": "project" }),
            json!({ "id": "m", "kind": "milestone", "parent": "p" }),
        ]);
        let r = rubric(&plan, plan.get("m").unwrap());
        assert_eq!(
            r.gaps,
            [
                Gap::NoTargetDate,
                Gap::NoDoneMeans,
                Gap::NoProjectLead,
                Gap::NoTasks
            ]
        );
        assert!(!r.valid);
        assert!(r.score.abs() < f64::EPSILON);
        assert_eq!(
            missing_line(&r.gaps),
            "missing: target date, done means…, project lead, tasks"
        );
    }

    #[test]
    fn a_milestone_outside_any_project_has_no_lead() {
        let plan = plan(&[
            json!({ "id": "m", "kind": "milestone", "dueDate": "2026-11-01",
                    "body": "Done means: x" }),
            json!({ "id": "t", "parent": "m" }),
        ]);
        let r = rubric(&plan, plan.get("m").unwrap());
        assert_eq!(r.gaps, [Gap::NoProjectLead]);
        assert!((r.score - 0.75).abs() < f64::EPSILON);
    }
}
