//! A board's structure on Linear: sub-issues, blocking and related
//! relations, an issue's milestone through its parent, and statuses mapped
//! by their type. Both directions, over the in-memory board and tracker.

use super::*;
use integrate::tracker::State;

fn quiet(w: &mut World) {
    let s = w.pass(false);
    assert_eq!((s.pulled, s.pushed), (0, 0), "settled: {s:?}");
}

#[test]
fn a_sub_issue_goes_under_its_parents_issue_even_when_made_first() {
    let mut w = World::linked();
    w.task("t-child", json!({ "parent": "t-parent" }));
    w.task("t-parent", json!({}));
    let s = w.pass(false);
    assert_eq!(s.created_remote, 2, "{s:?}");
    let (child, parent) = (w.issue_of("t-child"), w.issue_of("t-parent"));
    assert_eq!(w.tracker.value(&child, "parent"), json!(parent));
    assert_eq!(w.tracker.value(&parent, "parent"), Value::Null);
    quiet(&mut w);

    // Moved out from under it on Linear: the task leaves its parent.
    w.later();
    w.tracker.edit(&child, "parent", Value::Null);
    let s = w.pass(false);
    assert_eq!(s.pulled, 1, "{s:?}");
    assert_eq!(w.board.value("t-child", "parent"), Value::Null);

    // Put back under it on Linear: the parent comes back.
    w.later();
    w.tracker.edit(&child, "parent", json!(parent));
    w.pass(false);
    assert_eq!(w.board.value("t-child", "parent"), "t-parent");
    quiet(&mut w);
}

#[test]
fn sub_issues_made_in_linear_come_under_their_parents_task() {
    let mut w = World::linked();
    w.later();
    // The child is listed first: its parent's task does not exist yet.
    let child = w
        .tracker
        .open(values(json!({ "title": "Child", "status": "Todo" })));
    let parent = w
        .tracker
        .open(values(json!({ "title": "Parent", "status": "Todo" })));
    w.tracker.edit(&child, "parent", json!(parent));
    let blocker = w
        .tracker
        .open(values(json!({ "title": "Blocker", "status": "Todo" })));
    w.tracker.edit(&child, "blockedBy", json!([blocker]));
    let s = w.pass(false);
    assert_eq!(s.created_local, 3, "{s:?}");
    let task = |title: &str| {
        w.board
            .tasks
            .values()
            .find(|t| t.fields["title"] == title)
            .unwrap()
            .id
            .clone()
    };
    let (kid, mom, stop) = (task("Child"), task("Parent"), task("Blocker"));
    assert_eq!(w.board.value(&kid, "parent"), json!(mom));
    assert_eq!(w.board.value(&kid, "blockedBy"), json!([stop]));
    quiet(&mut w);
}

#[test]
fn blockers_and_related_tasks_become_relations_both_ways() {
    let mut w = World::linked();
    w.task(
        "t-a",
        json!({ "blockedBy": ["t-b", "t-local"], "relatedTo": ["t-c"] }),
    );
    w.task("t-b", json!({}));
    w.task("t-c", json!({ "relatedTo": ["t-a"] }));
    let s = w.pass(false);
    assert_eq!(s.created_remote, 3, "{s:?}");
    let (ia, ib, ic) = (w.issue_of("t-a"), w.issue_of("t-b"), w.issue_of("t-c"));
    assert_eq!(
        w.tracker.value(&ia, "blockedBy"),
        json!([ib]),
        "a blocker made after the task it blocks still crosses; one Linear lacks does not"
    );
    assert_eq!(w.tracker.value(&ia, "relatedTo"), json!([ic]));
    quiet(&mut w);

    // A blocker added on Linear comes back; the board's own blocker stays.
    w.later();
    w.tracker.edit(&ia, "blockedBy", json!([ib, ic]));
    let s = w.pass(false);
    assert!(s.pulled >= 1, "{s:?}");
    assert_eq!(
        w.board.value("t-a", "blockedBy"),
        json!(["t-b", "t-c", "t-local"])
    );

    // One removed on the board goes from Linear; one with an issue the
    // board has no task for stays there.
    w.later();
    let outside = w.tracker.open(values(json!({ "title": "Elsewhere" })));
    w.board
        .elsewhere
        .insert(format!("linear:{outside}"), "p-other".into());
    w.tracker.edit(&ia, "blockedBy", json!([ib, ic, outside]));
    w.pass(false);
    w.later();
    w.board.edit("t-a", "blockedBy", json!(["t-b", "t-local"]));
    let s = w.pass(false);
    assert_eq!(s.pushed, 1, "{s:?}");
    let mut want = vec![ib, outside];
    want.sort();
    assert_eq!(w.tracker.value(&ia, "blockedBy"), json!(want));
}

#[test]
fn an_issue_under_a_milestone_task_gets_that_milestone() {
    let mut w = World::linked();
    w.mapping.containers = true;
    assert!(w.containers(false).baseline);
    w.task("t-p", json!({ "kind": "project", "title": "Pairing" }));
    w.task(
        "t-m",
        json!({ "kind": "milestone", "title": "Beta", "parent": "t-p" }),
    );
    let s = w.containers(false);
    assert_eq!(s.created_remote, 2, "{s:?}");
    let (pid, mid) = (w.issue_of("t-p"), w.issue_of("t-m"));
    w.task("t-issue", json!({ "parent": "t-m" }));
    w.task("t-sub", json!({ "parent": "t-issue" }));
    let s = w.pass(false);
    assert_eq!(s.created_remote, 2, "{s:?}");
    let (issue, sub) = (w.issue_of("t-issue"), w.issue_of("t-sub"));
    let place = json!({ "project": pid, "milestone": mid });
    assert_eq!(w.tracker.value(&issue, "container"), place);
    assert_eq!(w.tracker.value(&sub, "container"), place);
    assert_eq!(w.tracker.value(&sub, "parent"), json!(issue));
    quiet(&mut w);

    // Taken out of the milestone on Linear: the task moves to the project.
    w.later();
    w.tracker.edit(
        &issue,
        "container",
        json!({ "project": pid, "milestone": null }),
    );
    w.pass(false);
    assert_eq!(w.board.value("t-issue", "parent"), "t-p");

    // Put back in it on Linear: the task names the milestone.
    w.later();
    w.tracker.edit(&issue, "container", place.clone());
    w.pass(false);
    assert_eq!(w.board.value("t-issue", "milestone"), "t-m");
    quiet(&mut w);
}

fn typed(w: &mut World) {
    w.mapping.statuses.clear();
    w.mapping.states.clear();
    w.mapping.state_types = [
        ("Backlog", "backlog"),
        ("Todo", "unstarted"),
        ("In Progress", "started"),
        ("In Review", "started"),
        ("Done", "completed"),
        ("Canceled", "canceled"),
    ]
    .iter()
    .map(|(name, kind)| State {
        name: (*name).into(),
        kind: (*kind).into(),
    })
    .collect();
}

#[test]
fn the_built_in_statuses_map_by_their_type() {
    let mut w = World::linked();
    typed(&mut w);
    w.task("t-draft", json!({ "status": "draft" }));
    w.task("t-ready", json!({ "status": "ready" }));
    w.task("t-working", json!({ "status": "working" }));
    w.task("t-review", json!({ "status": "review" }));
    w.task("t-landed", json!({ "status": "landed" }));
    let s = w.pass(false);
    assert!(s.unmapped.is_empty(), "{:?}", s.unmapped);
    for (task, state) in [
        ("t-draft", "Backlog"),
        ("t-ready", "Todo"),
        ("t-working", "In Progress"),
        ("t-review", "In Progress"),
        ("t-landed", "Done"),
    ] {
        assert_eq!(
            w.tracker.value(&w.issue_of(task), "status"),
            state,
            "{task}"
        );
    }
    quiet(&mut w);

    // States come back by type, to the status the board writes for it.
    w.later();
    w.tracker
        .edit(&w.issue_of("t-ready"), "status", json!("In Review"));
    w.tracker
        .edit(&w.issue_of("t-working"), "status", json!("Done"));
    w.pass(false);
    assert_eq!(w.board.value("t-ready", "status"), "working");
    assert_eq!(w.board.value("t-working", "status"), "landed");
    assert_eq!(
        w.board.value("t-review", "status"),
        "review",
        "a state that reads the same is left alone"
    );
}

#[test]
fn a_mapping_added_later_resends_the_statuses_already_linked() {
    let mut w = World::linked();
    w.mapping.statuses.clear();
    w.mapping.states.clear();
    w.task("t-1", json!({ "status": "working" }));
    let s = w.pass(false);
    assert_eq!(s.unmapped.len(), 1, "{s:?}");
    let issue = w.issue_of("t-1");
    assert_eq!(w.tracker.value(&issue, "status"), Value::Null);
    quiet(&mut w);

    w.mapping
        .statuses
        .insert("working".into(), "In Progress".into());
    let s = w.pass(false);
    assert_eq!(s.pushed, 1, "{s:?}");
    assert_eq!(w.tracker.value(&issue, "status"), "In Progress");
    quiet(&mut w);
}

#[test]
fn a_pair_synced_before_structure_sends_its_parent_and_blockers() {
    let mut w = World::linked();
    w.task("t-parent", json!({}));
    w.task(
        "t-child",
        json!({ "parent": "t-parent", "blockedBy": ["t-parent"] }),
    );
    w.task("t-alone", json!({}));
    w.pass(false);
    let (child, alone) = (w.issue_of("t-child"), w.issue_of("t-alone"));
    // As an older build left it: no structure on Linear or in the base.
    for id in [&child, &alone] {
        w.tracker
            .issues
            .borrow_mut()
            .get_mut(id)
            .unwrap()
            .values
            .retain(|k, _| !["parent", "blockedBy", "relatedTo"].contains(&k.as_str()));
    }
    for base in w.state.bases.values_mut() {
        for side in [&mut base.local, &mut base.remote] {
            side.retain(|k, _| !["parent", "blockedBy", "relatedTo"].contains(&k.as_str()));
        }
    }
    let s = w.pass(false);
    assert_eq!(s.pushed, 1, "only the task with structure sends: {s:?}");
    assert_eq!(
        w.tracker.value(&child, "parent"),
        json!(w.issue_of("t-parent"))
    );
    assert_eq!(
        w.tracker.value(&child, "blockedBy"),
        json!([w.issue_of("t-parent")])
    );
    quiet(&mut w);
}

#[test]
fn a_relation_list_linear_cut_short_is_left_alone() {
    let mut w = World::linked();
    w.task("t-a", json!({ "blockedBy": ["t-b"] }));
    w.task("t-b", json!({}));
    w.pass(false);
    let (ia, ib) = (w.issue_of("t-a"), w.issue_of("t-b"));
    w.later();
    {
        let mut issues = w.tracker.issues.borrow_mut();
        let issue = issues.get_mut(&ia).unwrap();
        issue.values.insert("blockedBy".into(), json!([]));
        issue.truncated = vec!["blockedBy".into(), "relatedTo".into()];
    }
    w.tracker.edit(&ia, "title", json!("renamed"));
    w.pass(false);
    assert_eq!(w.board.value("t-a", "title"), "renamed");
    assert_eq!(
        w.board.value("t-a", "blockedBy"),
        json!(["t-b"]),
        "a cut-short list is not pulled: {ib}"
    );
}
