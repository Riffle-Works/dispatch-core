//! The dependency graph: every task and container as a node, `parent` and
//! `blockedBy` as edges, the cycles among open work, and the order work can
//! go in. Cycle finding is Tarjan's, written without recursion so a long
//! chain cannot overflow the stack (ported from the old `graph.ts`).

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::Serialize;

use crate::assess::compare_tasks;
use crate::index::{Item, Plan};

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Node {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    /// The status's workflow type.
    pub state: String,
    pub assignee: Option<String>,
    pub estimate: Option<f64>,
    pub milestone: Option<String>,
    pub project: Option<String>,
    pub standing: Standing,
    pub on_cycle: bool,
    /// Its step in `layers`; `None` when closed, or on or behind a cycle.
    pub layer: Option<usize>,
    /// Outside the asked-for scope, drawn because an edge reaches it.
    pub external: bool,
}

/// Whether a node's work can go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// Completed or canceled.
    Closed,
    /// Open, and every blocker it names is closed or unknown.
    Ready,
    /// Open and held up by an open blocker.
    Waiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    /// `from` is the parent of `to`.
    Parent,
    /// `from` blocks `to` (`to` names `from` in `blockedBy`).
    Blocks,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    /// A `blocks` edge whose blocker is closed holds nothing up.
    pub resolved: bool,
    pub on_cycle: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Graph {
    /// Nodes in task order within each kind: containers first.
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// Each cycle among open blockers, in walk order.
    pub cycles: Vec<Vec<String>>,
    /// Open tasks in the order they can go: each layer waits only on earlier
    /// ones. Work on a cycle, or waiting on one, is in none.
    pub layers: Vec<Vec<String>>,
}

/// Tarjan's strongly connected components over `0..successors.len()`,
/// iteratively. Components come out in completion order.
pub fn strongly_connected(successors: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let n = successors.len();
    let mut index = vec![usize::MAX; n];
    let mut low = vec![0; n];
    let mut on_stack = vec![false; n];
    let mut stack = Vec::new();
    let mut out = Vec::new();
    let mut counter = 0;
    for start in 0..n {
        if index[start] != usize::MAX {
            continue;
        }
        let mut calls: Vec<(usize, usize)> = vec![(start, 0)];
        index[start] = counter;
        low[start] = counter;
        counter += 1;
        stack.push(start);
        on_stack[start] = true;
        while let Some(&mut (v, ref mut slot)) = calls.last_mut() {
            if let Some(&w) = successors[v].get(*slot) {
                *slot += 1;
                if index[w] == usize::MAX {
                    index[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    calls.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            calls.pop();
            if let Some(&(parent, _)) = calls.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                let mut component = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    component.push(w);
                    if w == v {
                        break;
                    }
                }
                out.push(component);
            }
        }
    }
    out
}

/// Cycles: components of two or more, or one node with an edge to itself.
/// Each is walked from its lowest index, taking the lowest unvisited
/// successor inside it; members the walk misses follow in index order.
pub fn find_cycles(successors: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut cycles: Vec<Vec<usize>> = strongly_connected(successors)
        .into_iter()
        .filter(|c| c.len() > 1 || successors[c[0]].contains(&c[0]))
        .map(|component| {
            let members: BTreeSet<usize> = component.iter().copied().collect();
            let mut walk = Vec::new();
            let mut seen = BTreeSet::new();
            let mut current = members.first().copied();
            while let Some(v) = current.filter(|v| seen.insert(*v)) {
                walk.push(v);
                current = successors[v]
                    .iter()
                    .copied()
                    .filter(|w| members.contains(w) && !seen.contains(w))
                    .min();
            }
            walk.extend(members.iter().filter(|m| !seen.contains(m)));
            walk
        })
        .collect();
    cycles.sort_by_key(|c| c[0]);
    cycles
}

/// The items under `root` (all of them when `None`) plus the blockers
/// outside it, containers first and then in task order, and which of them
/// are outside.
fn scope<'p>(plan: &'p Plan, root: Option<&str>) -> (Vec<&'p Item>, BTreeSet<&'p str>) {
    let inside = |i: &Item| {
        root.is_none_or(|r| {
            i.id == r
                || [&i.milestone, &i.project, &i.initiative]
                    .iter()
                    .any(|c| c.as_deref() == Some(r))
                || under(plan, i, r)
        })
    };
    let mut ids: BTreeSet<&str> = plan
        .items
        .values()
        .filter(|i| inside(i))
        .map(|i| i.id.as_str())
        .collect();
    let external: BTreeSet<&str> = ids
        .iter()
        .flat_map(|id| &plan.items[*id].blocked_by)
        .filter(|b| plan.get(b).is_some() && !ids.contains(b.as_str()))
        .map(String::as_str)
        .collect();
    ids.extend(&external);
    let mut ordered: Vec<&Item> = ids.iter().filter_map(|id| plan.get(id)).collect();
    let kind_rank = |k: &str| {
        ["initiative", "project", "milestone"]
            .iter()
            .position(|x| *x == k)
            .unwrap_or(3)
    };
    ordered.sort_by(|a, b| {
        kind_rank(&a.kind)
            .cmp(&kind_rank(&b.kind))
            .then_with(|| compare_tasks(a, b))
    });
    (ordered, external)
}

/// The edges among `ordered`, and the open-blocker → open-blocked
/// successors by position, for cycles and layers.
fn wire(
    plan: &Plan,
    ordered: &[&Item],
    at: &BTreeMap<&str, usize>,
) -> (Vec<Vec<usize>>, Vec<Edge>) {
    let mut successors = vec![Vec::new(); ordered.len()];
    let mut edges = Vec::new();
    for item in ordered {
        if let Some(parent) = item.parent.as_deref().filter(|p| at.contains_key(p)) {
            edges.push(Edge {
                from: parent.to_owned(),
                to: item.id.clone(),
                kind: EdgeKind::Parent,
                resolved: false,
                on_cycle: false,
            });
        }
        for blocker in item.blocked_by.iter().filter_map(|b| plan.get(b)) {
            let Some(&from) = at.get(blocker.id.as_str()) else {
                continue;
            };
            if blocker.is_open() && item.is_open() {
                successors[from].push(at[item.id.as_str()]);
            }
            edges.push(Edge {
                from: blocker.id.clone(),
                to: item.id.clone(),
                kind: EdgeKind::Blocks,
                resolved: !blocker.is_open(),
                on_cycle: false,
            });
        }
    }
    for s in &mut successors {
        s.sort_unstable();
        s.dedup();
    }
    (successors, edges)
}

/// The graph of everything under `root` (the whole board when `None`),
/// with blockers outside it drawn as external nodes.
pub fn graph(plan: &Plan, root: Option<&str>) -> Graph {
    let (ordered, external) = scope(plan, root);
    let at: BTreeMap<&str, usize> = ordered
        .iter()
        .enumerate()
        .map(|(n, i)| (i.id.as_str(), n))
        .collect();
    let (successors, mut edges) = wire(plan, &ordered, &at);
    let cycles = find_cycles(&successors);
    let cyclic: BTreeSet<usize> = cycles.iter().flatten().copied().collect();
    let stuck = reachable(&successors, cyclic.iter().copied());
    let layer = layers(&successors, &stuck, &ordered);
    let waiting = reachable(&successors, successors.iter().flatten().copied());
    for e in &mut edges {
        e.on_cycle = e.kind == EdgeKind::Blocks
            && !e.resolved
            && cycles
                .iter()
                .any(|c| c.contains(&at[e.from.as_str()]) && c.contains(&at[e.to.as_str()]));
    }
    let nodes = ordered
        .iter()
        .enumerate()
        .map(|(n, i)| Node {
            id: i.id.clone(),
            title: i.title.clone(),
            kind: i.kind.clone(),
            status: i.status.clone(),
            state: i.state.clone(),
            assignee: i.assignee.clone(),
            estimate: i.estimate,
            milestone: i.milestone.clone(),
            project: i.project.clone(),
            standing: match (i.is_open(), waiting.contains(&n)) {
                (false, _) => Standing::Closed,
                (true, false) => Standing::Ready,
                (true, true) => Standing::Waiting,
            },
            on_cycle: cyclic.contains(&n),
            layer: layer.get(&n).copied(),
            external: external.contains(i.id.as_str()),
        })
        .collect();
    let mut steps: Vec<Vec<String>> = Vec::new();
    for (n, l) in &layer {
        if steps.len() <= *l {
            steps.resize(*l + 1, Vec::new());
        }
        steps[*l].push(ordered[*n].id.clone());
    }
    let name = |c: &Vec<usize>| c.iter().map(|n| ordered[*n].id.clone()).collect();
    Graph {
        nodes,
        edges,
        cycles: cycles.iter().map(name).collect(),
        layers: steps,
    }
}

/// Whether `root` is above `item` through `parent`, for roots that are
/// plain tasks.
fn under(plan: &Plan, item: &Item, root: &str) -> bool {
    let mut seen = BTreeSet::new();
    let mut cursor = item.parent.as_deref();
    while let Some(p) = cursor {
        if p == root {
            return true;
        }
        if !seen.insert(p) {
            return false;
        }
        cursor = plan.get(p).and_then(|i| i.parent.as_deref());
    }
    false
}

/// Each open task's step: 0 when nothing open holds it, else one past its
/// latest blocker. Only open tasks (not containers) clear of `stuck` get a
/// step, and they keep the given order inside a step.
fn layers(
    successors: &[Vec<usize>],
    stuck: &BTreeSet<usize>,
    ordered: &[&Item],
) -> BTreeMap<usize, usize> {
    let n = successors.len();
    let mut indegree = vec![0usize; n];
    for (v, next) in successors.iter().enumerate() {
        if stuck.contains(&v) {
            continue;
        }
        for &w in next {
            indegree[w] += 1;
        }
    }
    let mut step = vec![0usize; n];
    let mut ready: Vec<usize> = (0..n)
        .filter(|v| indegree[*v] == 0 && !stuck.contains(v))
        .collect();
    let mut done = BTreeSet::new();
    while let Some(v) = ready.pop() {
        done.insert(v);
        for &w in &successors[v] {
            if stuck.contains(&w) {
                continue;
            }
            step[w] = step[w].max(step[v] + 1);
            indegree[w] -= 1;
            if indegree[w] == 0 {
                ready.push(w);
            }
        }
    }
    done.into_iter()
        .filter(|v| ordered[*v].is_task() && ordered[*v].is_open())
        .map(|v| (v, step[v]))
        .collect()
}

/// `from` and every node reachable from it. Seeded with every edge's
/// target, it is the nodes held up by an open blocker, down any chain.
fn reachable(successors: &[Vec<usize>], from: impl Iterator<Item = usize>) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    let mut stack: Vec<usize> = from.collect();
    while let Some(v) = stack.pop() {
        if out.insert(v) {
            stack.extend(&successors[v]);
        }
    }
    out
}

#[cfg(test)]
mod tests;
