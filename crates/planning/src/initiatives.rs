//! Initiatives nested in initiatives (G3): up to five levels, each with
//! several parents, and progress rolled up from every project and task
//! under them.
//!
//! An initiative is under another when its `parent` is that one or its
//! `initiatives` list names it; a project is under an initiative the same
//! way. A task counts once however many paths lead to it.

use std::collections::{BTreeMap, BTreeSet};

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
    /// Sub-initiatives not shown: below the deepest level, or past the
    /// most one tree shows.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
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

/// The most initiatives one tree shows: with several parents, the same
/// initiative can sit under many others, and a tree that copied each path
/// would grow as the fifth power of the board.
pub const MAX_NODES: usize = 256;

/// What is under what, read from the plan once.
struct Index<'p> {
    plan: &'p Plan,
    /// Initiative id to the initiatives directly under it.
    initiatives: BTreeMap<&'p str, Vec<&'p Item>>,
    /// Initiative id to the projects directly under it.
    projects: BTreeMap<&'p str, Vec<&'p Item>>,
    /// Container id to the tasks whose nearest containers include it.
    tasks: BTreeMap<&'p str, Vec<&'p str>>,
}

fn under<'a, 'p>(map: &'a BTreeMap<&'p str, Vec<&'p Item>>, id: &str) -> &'a [&'p Item] {
    map.get(id).map_or(&[], Vec::as_slice)
}

impl<'p> Index<'p> {
    fn new(plan: &'p Plan) -> Index<'p> {
        let mut index = Index {
            plan,
            initiatives: BTreeMap::new(),
            projects: BTreeMap::new(),
            tasks: BTreeMap::new(),
        };
        for item in plan.items.values() {
            let map = match item.kind.as_str() {
                "initiative" => &mut index.initiatives,
                "project" => &mut index.projects,
                "task" => {
                    for c in [&item.milestone, &item.project, &item.initiative]
                        .into_iter()
                        .flatten()
                    {
                        index.tasks.entry(c.as_str()).or_default().push(&item.id);
                    }
                    continue;
                }
                _ => continue,
            };
            let parents: BTreeSet<&str> = item
                .parent
                .iter()
                .chain(&item.initiatives)
                .map(String::as_str)
                .collect();
            for parent in parents {
                map.entry(parent).or_default().push(item);
            }
        }
        index
    }

    /// Every task under `id` to the deepest level, each initiative visited
    /// once.
    fn rolled(&self, id: &'p str) -> BTreeSet<&'p str> {
        let mut seen: BTreeSet<&str> = BTreeSet::from([id]);
        let mut level = vec![id];
        let mut tasks = BTreeSet::new();
        for depth in 1..=MAX_DEPTH {
            let mut next = Vec::new();
            for i in level {
                let projects = under(&self.projects, i).iter().map(|p| p.id.as_str());
                for c in std::iter::once(i).chain(projects) {
                    tasks.extend(self.tasks.get(c).into_iter().flatten().copied());
                }
                if depth < MAX_DEPTH {
                    for child in under(&self.initiatives, i) {
                        if seen.insert(&child.id) {
                            next.push(child.id.as_str());
                        }
                    }
                }
            }
            level = next;
        }
        tasks
    }

    fn node(
        &self,
        item: &'p Item,
        depth: usize,
        path: &mut Vec<&'p str>,
        budget: &mut usize,
    ) -> Node {
        *budget = budget.saturating_sub(1);
        let tasks = self.rolled(&item.id);
        let items: Vec<&Item> = tasks.iter().filter_map(|t| self.plan.get(t)).collect();
        let mut children = Vec::new();
        let mut truncated = false;
        for child in under(&self.initiatives, &item.id) {
            // A loop through several parents is cut where it closes.
            if path.contains(&child.id.as_str()) {
                continue;
            }
            if depth == MAX_DEPTH || *budget == 0 {
                truncated = true;
                continue;
            }
            path.push(&child.id);
            children.push(self.node(child, depth + 1, path, budget));
            path.pop();
        }
        Node {
            id: item.id.clone(),
            title: item.title.clone(),
            depth,
            projects: under(&self.projects, &item.id)
                .iter()
                .map(|p| p.id.clone())
                .collect(),
            progress: progress_of(&items),
            children,
            truncated,
        }
    }
}

/// `id` and everything under it, or `None` when it is no initiative. At
/// most `MAX_NODES` initiatives are shown; progress always counts every
/// task under each one shown.
pub fn tree(plan: &Plan, id: &str) -> Option<Node> {
    let item = plan.get(id).filter(|i| i.kind == "initiative")?;
    let index = Index::new(plan);
    let mut budget = MAX_NODES;
    Some(index.node(item, 1, &mut vec![item.id.as_str()], &mut budget))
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

    fn count(n: &Node) -> usize {
        1 + n.children.iter().map(count).sum::<usize>()
    }

    #[test]
    fn a_wide_web_of_parents_stays_within_the_node_cap() {
        // Five levels of twelve, each under every one above: 12^5 paths.
        let mut items = Vec::new();
        for level in 0..5 {
            for i in 0..12 {
                let parents: Vec<String> = if level == 0 {
                    vec!["e-top".into()]
                } else {
                    (0..12).map(|j| format!("e-{}-{j}", level - 1)).collect()
                };
                items.push(json!({ "id": format!("e-{level}-{i}"), "kind": "initiative", "initiatives": parents }));
            }
        }
        items.push(json!({ "id": "e-top", "kind": "initiative" }));
        items.push(json!({ "id": "t-1", "parent": "e-0-0" }));
        let p = plan(&items);
        let t = tree(&p, "e-top").unwrap();
        assert!(count(&t) <= MAX_NODES);
        assert_eq!(t.progress.total, 1);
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
