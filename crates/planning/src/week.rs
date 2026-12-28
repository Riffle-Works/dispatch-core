//! My week: one person's open tasks, one section per milestone in display
//! order, then the tasks in no milestone. A section is "this week" when its
//! milestone, in an active project, is overdue or due within six days.
//! Ported from the old `buildWeekView`, with the person's capacity beside it.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::Serialize;

use crate::assess::{Assessment, Status, compare_milestones, compare_tasks};
use crate::index::{Item, Plan};
use crate::progress::Progress;

/// Sections due on or before today plus this many days count as this week.
pub const THIS_WEEK_DAYS: i64 = 6;

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: String,
    pub title: String,
    pub priority: String,
    pub status: String,
    pub state: String,
    pub estimate: Option<f64>,
    pub due: Option<String>,
    /// The allocation gave it to this person within `newBadgeDays`.
    pub new: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    /// `None` for the tasks in no milestone.
    pub milestone: Option<String>,
    pub title: Option<String>,
    pub project: Option<String>,
    pub due: Option<String>,
    pub days_left: Option<i64>,
    pub status: Option<Status>,
    pub progress: Option<Progress>,
    pub this_week: bool,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WeekTotals {
    pub open: usize,
    pub this_week: usize,
    /// Overdue milestones (in active projects) they hold open tasks in.
    pub overdue: usize,
    pub new: usize,
    /// Estimated points of their open tasks this week.
    pub points_this_week: f64,
}

/// The person asking, as this project knows them.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct You {
    pub person: String,
    /// Every name tasks use for you (`ada`, `human:ada`, an alias), all one
    /// person.
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Week {
    pub person: String,
    /// Who asking for no one in particular would show: you.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub you: Option<You>,
    pub today: String,
    pub capacity: Option<f64>,
    pub sections: Vec<Section>,
    pub totals: WeekTotals,
}

fn row(item: &Item, new: &BTreeSet<String>) -> Row {
    Row {
        id: item.id.clone(),
        title: item.title.clone(),
        priority: item.priority.clone(),
        status: item.status.clone(),
        state: item.state.clone(),
        estimate: item.estimate,
        due: item.due.clone(),
        new: new.contains(&item.id),
    }
}

/// `person`'s week: the tasks assigned to them under any of `names`. `new`
/// names the tasks a recent allocation gave them.
pub fn week(
    plan: &Plan,
    assessments: &BTreeMap<String, Assessment>,
    person: &str,
    names: &BTreeSet<String>,
    new: &BTreeSet<String>,
) -> Week {
    let mut by_milestone: BTreeMap<&str, Vec<&Item>> = BTreeMap::new();
    let mut loose: Vec<&Item> = Vec::new();
    let theirs = |a: &str| a == person || names.contains(a);
    for task in plan
        .items
        .values()
        .filter(|t| t.is_task() && t.is_open() && t.assignee.as_deref().is_some_and(theirs))
    {
        match task.milestone.as_deref().filter(|m| plan.get(m).is_some()) {
            Some(m) => by_milestone.entry(m).or_default().push(task),
            None => loose.push(task),
        }
    }
    let mut milestones: Vec<&Item> = by_milestone.keys().filter_map(|m| plan.get(m)).collect();
    milestones.sort_by(|a, b| compare_milestones(plan, assessments)(a, b));
    let mut sections: Vec<Section> = milestones
        .into_iter()
        .map(|m| {
            let a = assessments.get(&m.id);
            let active = m
                .project
                .as_deref()
                .is_none_or(|p| plan.is_active_project(p));
            let days_left = a.and_then(|a| a.days_left);
            let status = a.map(|a| a.status);
            let mut rows = by_milestone.remove(m.id.as_str()).unwrap_or_default();
            rows.sort_by(|x, y| compare_tasks(x, y));
            Section {
                milestone: Some(m.id.clone()),
                title: Some(m.title.clone()),
                project: m.project.clone(),
                due: m.due.clone(),
                days_left,
                status,
                progress: a.map(|a| a.progress),
                this_week: active
                    && (status == Some(Status::Overdue)
                        || days_left.is_some_and(|d| d <= THIS_WEEK_DAYS)),
                rows: rows.into_iter().map(|t| row(t, new)).collect(),
            }
        })
        .collect();
    if !loose.is_empty() {
        loose.sort_by(|x, y| compare_tasks(x, y));
        sections.push(Section {
            milestone: None,
            title: None,
            project: None,
            due: None,
            days_left: None,
            status: None,
            progress: None,
            this_week: false,
            rows: loose.into_iter().map(|t| row(t, new)).collect(),
        });
    }
    let mut totals = WeekTotals::default();
    for s in &sections {
        totals.open += s.rows.len();
        totals.new += s.rows.iter().filter(|r| r.new).count();
        if s.this_week {
            totals.this_week += s.rows.len();
            totals.points_this_week += s.rows.iter().filter_map(|r| r.estimate).sum::<f64>();
            if s.status == Some(Status::Overdue) {
                totals.overdue += 1;
            }
        }
    }
    Week {
        person: person.to_owned(),
        you: None,
        today: plan.today.clone(),
        // A capacity set under any of their names comes before the default.
        capacity: std::iter::once(person)
            .chain(names.iter().map(String::as_str))
            .find_map(|n| plan.settings.capacity.get(n).copied())
            .or(plan.settings.default_capacity),
        sections,
        totals,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::assess::assess_all;
    use crate::fixture::plan;

    #[test]
    fn sections_follow_milestone_order_and_count_this_week() {
        let plan = plan(&[
            json!({ "id": "p", "kind": "project", "status": "working", "assignee": "human:me" }),
            json!({ "id": "soon", "kind": "milestone", "parent": "p", "dueDate": "2026-10-30" }),
            json!({ "id": "late", "kind": "milestone", "parent": "p", "dueDate": "2026-10-20" }),
            json!({ "id": "far", "kind": "milestone", "parent": "p", "dueDate": "2026-12-20" }),
            json!({ "id": "a", "parent": "soon", "assignee": "human:me", "estimate": 2 }),
            json!({ "id": "b", "parent": "late", "assignee": "human:me", "estimate": 3 }),
            json!({ "id": "c", "parent": "far", "assignee": "human:me" }),
            json!({ "id": "d", "assignee": "human:me" }),
            json!({ "id": "e", "parent": "soon", "assignee": "human:other" }),
            json!({ "id": "f", "parent": "soon", "assignee": "human:me", "status": "landed" }),
        ]);
        let w = week(
            &plan,
            &assess_all(&plan),
            "human:me",
            &BTreeSet::new(),
            &BTreeSet::from(["a".to_owned()]),
        );
        let order: Vec<Option<&str>> = w.sections.iter().map(|s| s.milestone.as_deref()).collect();
        assert_eq!(order, [Some("late"), Some("soon"), Some("far"), None]);
        let flags: Vec<bool> = w.sections.iter().map(|s| s.this_week).collect();
        assert_eq!(flags, [true, true, false, false]);
        assert_eq!(
            w.totals,
            WeekTotals {
                open: 4,
                this_week: 2,
                overdue: 1,
                new: 1,
                points_this_week: 5.0
            }
        );
    }

    #[test]
    fn a_paused_project_is_never_this_week() {
        let plan = plan(&[
            json!({ "id": "p", "kind": "project", "status": "draft" }),
            json!({ "id": "m", "kind": "milestone", "parent": "p", "dueDate": "2026-10-20" }),
            json!({ "id": "a", "parent": "m", "assignee": "human:me" }),
        ]);
        let w = week(
            &plan,
            &assess_all(&plan),
            "human:me",
            &BTreeSet::new(),
            &BTreeSet::new(),
        );
        assert!(!w.sections[0].this_week);
        assert_eq!(w.totals.overdue, 0);
    }

    #[test]
    fn one_person_under_several_names_has_one_week() {
        let mut plan = plan(&[
            json!({ "id": "a", "assignee": "ada" }),
            json!({ "id": "b", "assignee": "human:ada" }),
            json!({ "id": "c", "assignee": "human:mac" }),
            json!({ "id": "d", "assignee": "bob" }),
        ]);
        plan.settings.default_capacity = Some(6.0);
        plan.settings.capacity.insert("human:mac".into(), 9.0);
        let names = BTreeSet::from(["ada", "human:ada", "human:mac"].map(String::from));
        let w = week(
            &plan,
            &assess_all(&plan),
            "human:ada",
            &names,
            &BTreeSet::new(),
        );
        let ids: BTreeSet<&str> = w.sections[0].rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, BTreeSet::from(["a", "b", "c"]));
        assert_eq!(w.person, "human:ada");
        assert_eq!(w.capacity, Some(9.0), "set under one of their names");
    }
}
