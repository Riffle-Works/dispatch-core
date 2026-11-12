//! Ported from the old `graph.test.ts` (cycles, resolved edges, order),
//! plus the layers and scope.

use serde_json::json;

use super::*;
use crate::fixture::plan;

#[test]
fn finds_the_three_cycle_and_the_self_loop_in_walk_order() {
    // 0 → 2 → 1 → 0, 3 → 3, 4 → 0 (outside the cycle).
    let succ = vec![vec![2], vec![0], vec![1], vec![3], vec![0]];
    assert_eq!(find_cycles(&succ), [vec![0, 2, 1], vec![3]]);
}

#[test]
fn cycles_handle_long_chains_without_recursion() {
    let n = 200_000;
    let mut succ: Vec<Vec<usize>> = (0..n).map(|v| vec![v + 1]).collect();
    succ[n - 1] = vec![0];
    let cycles = find_cycles(&succ);
    assert_eq!(cycles.len(), 1);
    assert_eq!(cycles[0].len(), n);
    assert_eq!(cycles[0][..3], [0, 1, 2]);
}

#[test]
fn closed_blockers_resolve_their_edges_and_free_the_task() {
    let g = graph(
        &plan(&[
            json!({ "id": "a", "status": "landed" }),
            json!({ "id": "b", "blockedBy": ["a"], "status": "ready" }),
            json!({ "id": "c", "blockedBy": ["b"], "status": "ready" }),
        ]),
        None,
    );
    let edge = |from: &str| g.edges.iter().find(|e| e.from == from).unwrap();
    assert!(edge("a").resolved);
    assert!(!edge("b").resolved);
    let node = |id: &str| g.nodes.iter().find(|n| n.id == id).unwrap();
    assert_eq!(node("a").standing, Standing::Closed);
    assert_eq!(node("b").standing, Standing::Ready);
    assert_eq!(node("c").standing, Standing::Waiting);
    assert_eq!(g.layers, [vec!["b".to_owned()], vec!["c".to_owned()]]);
    assert_eq!(node("a").layer, None, "closed work has no step");
}

/// Containers come first, then tasks in task order; parent edges point from
/// the parent.
#[test]
fn nodes_come_in_kind_then_task_order_with_parent_edges() {
    let g = graph(
        &plan(&[
            json!({ "id": "m", "kind": "milestone", "parent": "p" }),
            json!({ "id": "p", "kind": "project" }),
            json!({ "id": "t-low", "parent": "m", "priority": "low" }),
            json!({ "id": "t-urgent", "parent": "m", "priority": "urgent" }),
        ]),
        None,
    );
    let ids: Vec<&str> = g.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["p", "m", "t-urgent", "t-low"]);
    let parents: Vec<(&str, &str)> = g
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Parent)
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    assert_eq!(parents, [("p", "m"), ("m", "t-urgent"), ("m", "t-low")]);
}

#[test]
fn work_on_or_behind_a_cycle_has_no_step_and_its_edges_are_flagged() {
    let g = graph(
        &plan(&[
            json!({ "id": "a", "blockedBy": ["b"] }),
            json!({ "id": "b", "blockedBy": ["a"] }),
            json!({ "id": "c", "blockedBy": ["a"] }),
            json!({ "id": "d" }),
        ]),
        None,
    );
    assert_eq!(g.cycles, [vec!["a".to_owned(), "b".to_owned()]]);
    assert_eq!(g.layers, [vec!["d".to_owned()]]);
    let on: Vec<bool> = g.edges.iter().map(|e| e.on_cycle).collect();
    assert_eq!(on.iter().filter(|x| **x).count(), 2);
    let c = g.nodes.iter().find(|n| n.id == "c").unwrap();
    assert_eq!(c.standing, Standing::Waiting);
}

/// A scope keeps what is under the root and draws outside blockers as
/// external nodes.
#[test]
fn a_scope_adds_outside_blockers_as_externals() {
    let g = graph(
        &plan(&[
            json!({ "id": "m", "kind": "milestone" }),
            json!({ "id": "in", "parent": "m", "blockedBy": ["out"] }),
            json!({ "id": "sub", "parent": "in" }),
            json!({ "id": "out" }),
            json!({ "id": "far" }),
        ]),
        Some("m"),
    );
    let ids: BTreeSet<&str> = g.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, BTreeSet::from(["m", "in", "sub", "out"]));
    assert!(g.nodes.iter().find(|n| n.id == "out").unwrap().external);
    let unknown = graph(&plan(&[json!({ "id": "a" })]), Some("nope"));
    assert!(unknown.nodes.is_empty(), "an unknown root has no graph");
}
