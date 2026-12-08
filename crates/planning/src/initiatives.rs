//! Initiatives nested in initiatives (G3): up to five levels, each with
//! several parents, and progress rolled up from every project and task
//! under them.
//!
//! An initiative is under another when its `parent` is that one or its
//! `initiatives` list names it; a project is under an initiative the same
//! way. A task counts once however many paths lead to it.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::Serialize;

use crate::index::{Item, Plan};
use crate::progress::{Progress, progress_of};

/// The deepest nesting shown: an initiative and four levels under it.
pub const MAX_DEPTH: usize = 5;

/// One initiative, with what is under it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Node {
    pub id: String,
    pub title: String,
    /// 1 for the one asked for.
    pub depth: usize,
    /// Projects directly under it.
    pub projects: Vec<String>,
    /// Every task under it, at any depth, each counted once.
    pub progress: Progress,
    pub children: Vec<Node>,
    /// Sub-initiatives below the deepest level, not shown.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

fn under(item: &Item, id: &str) -> bool {
    item.parent.as_deref() == Some(id) || item.initiatives.iter().any(|i| i == id)
}

/// The items of `kind` directly under `id`, in id order.
fn directly_under<'p>(plan: &'p Plan, id: &str, kind: &'p str) -> Vec<&'p Item> {
    plan.of_kind(kind).filter(|i| under(i, id)).collect()
}

/// The initiatives a top-level view starts from: those under no other.
pub fn roots(plan: &Plan) -> Vec<&Item> {
    plan.of_kind("initiative")
        .filter(|i| {
            let parents = i.parent.iter().chain(&i.initiatives);
            !parents
                .into_iter()
                .any(|p| plan.get(p).is_some_and(|p| p.kind == "initiative"))
        })
        .collect()
}

/// `id` and everything under it, or `None` when it is no initiative.
pub fn tree(plan: &Plan, id: &str) -> Option<Node> {
    let item = plan.get(id).filter(|i| i.kind == "initiative")?;
    let mut path = vec![id.to_owned()];
    Some(node(plan, item, 1, &mut path).0)
}

/// The node, and the ids of every task under it.
fn node(
    plan: &Plan,
    item: &Item,
    depth: usize,
    path: &mut Vec<String>,
) -> (Node, BTreeSet<String>) {
    let mut tasks: BTreeSet<String> = plan
        .tasks_in(&item.id)
        .iter()
        .map(|t| t.id.clone())
        .collect();
    let projects = directly_under(plan, &item.id, "project");
    for p in &projects {
        tasks.extend(plan.tasks_in(&p.id).iter().map(|t| t.id.clone()));
    }
    let mut children = Vec::new();
    let mut truncated = false;
    for child in directly_under(plan, &item.id, "initiative") {
        // A loop through several parents is cut where it closes.
        if path.contains(&child.id) {
            continue;
        }
        if depth == MAX_DEPTH {
            truncated = true;
            continue;
        }
        path.push(child.id.clone());
        let (n, under) = node(plan, child, depth + 1, path);
        path.pop();
        tasks.extend(under);
        children.push(n);
    }
    let items: Vec<&Item> = tasks.iter().filter_map(|t| plan.get(t)).collect();
    (
        Node {
            id: item.id.clone(),
            title: item.title.clone(),
            depth,
            projects: projects.iter().map(|p| p.id.clone()).collect(),
            progress: progress_of(&items),
            children,
            truncated,
        },
        tasks,
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fixture::plan;

    // G3, test first: nesting and progress roll up across levels, each task
    // once.
    #[test]
    fn progress_rolls_up_across_levels_once_per_task() {
        let p = plan(json!([
            { "id": "e-i1", "kind": "initiative", "title": "Grow" },
            { "id": "e-i2", "kind": "initiative", "title": "Retain", "parent": "e-i1" },
            { "id": "e-i3", "kind": "initiative", "title": "Activate", "initiatives": ["e-i1", "e-i2"] },
            { "id": "e-p1", "kind": "project", "title": "Onboarding", "parent": "e-i2" },
            { "id": "e-p2", "kind": "project", "title": "Emails", "parent": "e-i3", "initiatives": ["e-i2"] },
            { "id": "t-1", "parent": "e-p1", "status": "landed" },
            { "id": "t-2", "parent": "e-p1" },
            { "id": "t-3", "parent": "e-p2" }
        ]).as_array().unwrap());
        let t = tree(&p, "e-i1").unwrap();
        assert_eq!(t.progress.total, 3);
        assert_eq!(t.progress.completed, 1);
        let ids: Vec<&str> = t.children.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["e-i2", "e-i3"]);
        let retain = &t.children[0];
        assert_eq!(retain.depth, 2);
        assert_eq!(retain.projects, vec!["e-p1", "e-p2"]);
        assert_eq!(retain.children[0].id, "e-i3");
        assert_eq!(retain.children[0].progress.total, 1);
        assert_eq!(
            roots(&p).iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec!["e-i1"]
        );
        assert_eq!(tree(&p, "e-p1"), None);
    }

    #[test]
    fn nesting_stops_at_five_levels_and_loops_are_cut() {
        let p = plan(
            json!([
                { "id": "e-1", "kind": "initiative", "initiatives": ["e-6"] },
                { "id": "e-2", "kind": "initiative", "parent": "e-1" },
                { "id": "e-3", "kind": "initiative", "parent": "e-2" },
                { "id": "e-4", "kind": "initiative", "parent": "e-3" },
                { "id": "e-5", "kind": "initiative", "parent": "e-4" },
                { "id": "e-6", "kind": "initiative", "parent": "e-5" }
            ])
            .as_array()
            .unwrap(),
        );
        let mut n = tree(&p, "e-1").unwrap();
        let mut depth = 1;
        while let Some(child) = n.children.first().cloned() {
            n = child;
            depth += 1;
        }
        assert_eq!(depth, MAX_DEPTH);
        assert!(n.truncated);
        // e-6 sits above e-1 too; starting there, the loop closes at e-6.
        let top = tree(&p, "e-6").unwrap();
        assert!(top.children.iter().all(|c| c.id != "e-6"));
    }
}
