//! The timeline's order: initiatives by priority and manual order, each
//! project under its initiative (the nearest above it, else the first it
//! names), then the projects with none. Allocation and the digest walk
//! projects in this order too.

use std::cmp::Ordering;

use crate::index::{Item, Plan, by_sort_order, priority_rank};

/// Priority (none last), manual order, then id.
pub fn compare_ranked(a: &Item, b: &Item) -> Ordering {
    priority_rank(&a.priority)
        .cmp(&priority_rank(&b.priority))
        .then_with(|| by_sort_order(a, b))
        .then_with(|| a.id.cmp(&b.id))
}

/// Projects grouped by initiative, in order; the last group (`None`) holds
/// the projects with no initiative. Empty groups are left out.
pub fn groups(plan: &Plan) -> Vec<(Option<&Item>, Vec<&Item>)> {
    let mut initiatives: Vec<&Item> = plan.of_kind("initiative").collect();
    initiatives.sort_by(|a, b| compare_ranked(a, b));
    let mut out: Vec<(Option<&Item>, Vec<&Item>)> = Vec::new();
    for initiative in initiatives {
        let mut projects: Vec<&Item> = plan
            .of_kind("project")
            .filter(|p| p.initiative.as_deref() == Some(initiative.id.as_str()))
            .collect();
        if !projects.is_empty() {
            projects.sort_by(|a, b| compare_ranked(a, b));
            out.push((Some(initiative), projects));
        }
    }
    let mut loose: Vec<&Item> = plan
        .of_kind("project")
        .filter(|p| p.initiative.is_none())
        .collect();
    if !loose.is_empty() {
        loose.sort_by(|a, b| compare_ranked(a, b));
        out.push((None, loose));
    }
    out
}

/// Every project in timeline order.
pub fn projects_in_order(plan: &Plan) -> Vec<&Item> {
    groups(plan).into_iter().flat_map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fixture::plan;

    #[test]
    fn projects_come_under_their_initiative_then_the_rest() {
        let plan = plan(&[
            json!({ "id": "i-low", "kind": "initiative", "priority": "low" }),
            json!({ "id": "i-top", "kind": "initiative", "priority": "urgent" }),
            json!({ "id": "a", "kind": "project", "parent": "i-low" }),
            json!({ "id": "b", "kind": "project", "initiatives": ["i-top"] }),
            json!({ "id": "c", "kind": "project", "parent": "i-top", "priority": "high" }),
            json!({ "id": "d", "kind": "project" }),
        ]);
        let ids: Vec<&str> = projects_in_order(&plan)
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(ids, ["c", "b", "a", "d"]);
        let g = groups(&plan);
        assert_eq!(g.len(), 3);
        assert!(g[2].0.is_none());
    }
}
