//! Edit parity with Linear: an issue's estimate, due date, cycle,
//! duplicate and archive, and a project's or milestone's dates, status,
//! lead and project, each both ways.

use super::*;

fn quiet(w: &mut World) {
    let s = w.pass(false);
    assert_eq!((s.pulled, s.pushed), (0, 0), "settled: {s:?}");
}

fn quiet_containers(w: &mut World) {
    let s = w.containers(false);
    assert_eq!((s.pulled, s.pushed), (0, 0), "settled: {s:?}");
}

#[test]
fn estimate_due_date_and_cycle_cross_both_ways() {
    let mut w = World::linked();
    w.task(
        "t-1",
        json!({ "estimate": 3, "dueDate": "2026-12-20", "cycle": 4 }),
    );
    w.pass(false);
    let issue = w.issue_of("t-1");
    assert_eq!(w.tracker.value(&issue, "estimate"), json!(3));
    assert_eq!(w.tracker.value(&issue, "dueDate"), "2026-12-20");
    assert_eq!(w.tracker.value(&issue, "cycle"), json!(4));
    quiet(&mut w);

    w.later();
    w.tracker.edit(&issue, "estimate", json!(5));
    w.tracker.edit(&issue, "dueDate", json!("2027-01-04"));
    w.tracker.edit(&issue, "cycle", Value::Null);
    let s = w.pass(false);
    assert!(s.pulled >= 1, "{s:?}");
    assert_eq!(w.board.value("t-1", "estimate"), json!(5));
    assert_eq!(w.board.value("t-1", "dueDate"), "2027-01-04");
    assert_eq!(w.board.value("t-1", "cycle"), Value::Null);
    quiet(&mut w);

    w.later();
    w.board.edit("t-1", "estimate", Value::Null);
    w.board.edit("t-1", "cycle", json!({ "number": 5 }));
    let s = w.pass(false);
    assert_eq!(s.pushed, 1, "{s:?}");
    assert_eq!(w.tracker.value(&issue, "estimate"), Value::Null);
    assert_eq!(w.tracker.value(&issue, "cycle"), json!(5));
}

#[test]
fn archiving_crosses_both_ways() {
    let mut w = World::linked();
    w.task("t-1", json!({}));
    w.pass(false);
    let issue = w.issue_of("t-1");
    assert_eq!(w.tracker.value(&issue, "archived"), json!(false));

    w.later();
    w.board
        .edit("t-1", "archivedAt", json!("2026-12-10T00:00:00Z"));
    let s = w.pass(false);
    assert_eq!(s.pushed, 1, "{s:?}");
    assert_eq!(w.tracker.value(&issue, "archived"), json!(true));
    quiet(&mut w);

    w.later();
    w.tracker.edit(&issue, "archived", json!(false));
    w.pass(false);
    assert_eq!(w.board.value("t-1", "archivedAt"), Value::Null);

    w.later();
    w.tracker.edit(&issue, "archived", json!(true));
    w.pass(false);
    assert!(w.board.value("t-1", "archivedAt").is_string());
    quiet(&mut w);
}

#[test]
fn an_unarchive_that_leaves_the_issue_time_alone_still_comes_back() {
    let mut w = World::linked();
    w.task("t-1", json!({ "archivedAt": "2026-12-10T00:00:00Z" }));
    w.pass(false);
    let issue = w.issue_of("t-1");
    assert_eq!(w.tracker.value(&issue, "archived"), json!(true));
    quiet(&mut w);

    // As Linear does it: archived no more, the issue's time unchanged.
    w.later();
    {
        let mut issues = w.tracker.issues.borrow_mut();
        let i = issues.get_mut(&issue).unwrap();
        i.archived = false;
        i.values.insert("archived".into(), json!(false));
    }
    let s = w.pass(false);
    assert_eq!(s.pulled, 1, "{s:?}");
    assert_eq!(w.board.value("t-1", "archivedAt"), Value::Null);
    quiet(&mut w);
}

#[test]
fn a_duplicate_crosses_both_ways() {
    let mut w = World::linked();
    w.task("t-a", json!({}));
    w.task("t-b", json!({ "duplicateOf": "t-a" }));
    w.pass(false);
    let (ia, ib) = (w.issue_of("t-a"), w.issue_of("t-b"));
    assert_eq!(w.tracker.value(&ib, "duplicateOf"), json!(ia));
    quiet(&mut w);

    w.later();
    w.tracker.edit(&ib, "duplicateOf", Value::Null);
    w.tracker.edit(&ia, "duplicateOf", json!(ib));
    w.pass(false);
    assert_eq!(w.board.value("t-b", "duplicateOf"), Value::Null);
    assert_eq!(w.board.value("t-a", "duplicateOf"), "t-b");
    quiet(&mut w);
}

#[test]
fn a_pair_synced_before_these_fields_sends_only_what_it_has() {
    let mut w = World::linked();
    w.task("t-set", json!({ "estimate": 2 }));
    w.task("t-bare", json!({}));
    w.pass(false);
    let (set, bare) = (w.issue_of("t-set"), w.issue_of("t-bare"));
    let added = ["estimate", "dueDate", "cycle", "archived", "duplicateOf"];
    for id in [&set, &bare] {
        w.tracker
            .issues
            .borrow_mut()
            .get_mut(id)
            .unwrap()
            .values
            .retain(|k, _| !added.contains(&k.as_str()));
    }
    for base in w.state.bases.values_mut() {
        for side in [&mut base.local, &mut base.remote] {
            side.retain(|k, _| !added.contains(&k.as_str()));
        }
    }
    let s = w.pass(false);
    assert_eq!(s.pushed, 1, "only the task with an estimate sends: {s:?}");
    assert_eq!(w.tracker.value(&set, "estimate"), json!(2));
    assert_eq!(w.board.value("t-bare", "estimate"), Value::Null);
    quiet(&mut w);
}

fn container_world() -> World {
    let mut w = World::linked();
    w.mapping.containers = true;
    w.mapping.people.insert(WYAT.into(), "user-wyat".into());
    assert!(w.containers(false).baseline);
    w
}

#[test]
fn a_projects_dates_status_and_lead_cross_both_ways() {
    let mut w = container_world();
    w.task(
        "t-p",
        json!({
            "kind": "project", "title": "Launch", "startDate": "2026-12-01",
            "dueDate": "2027-02-01", "containerStatus": "started", "lead": WYAT
        }),
    );
    let s = w.containers(false);
    assert_eq!(s.created_remote, 1, "{s:?}");
    let pid = w.issue_of("t-p");
    let sent = w.tracker.containers.borrow()[&pid].values.clone();
    assert_eq!(sent["startDate"], "2026-12-01");
    assert_eq!(sent["dueDate"], "2027-02-01");
    assert_eq!(sent["state"], "started");
    assert_eq!(sent["lead"], "user-wyat");
    quiet_containers(&mut w);

    w.later();
    w.tracker
        .edit_container(&pid, "dueDate", json!("2027-03-01"));
    w.tracker.edit_container(&pid, "state", json!("paused"));
    w.tracker.edit_container(&pid, "lead", Value::Null);
    let s = w.containers(false);
    assert_eq!(s.pulled, 1, "{s:?}");
    assert_eq!(w.board.value("t-p", "dueDate"), "2027-03-01");
    assert_eq!(w.board.value("t-p", "containerStatus"), "paused");
    assert_eq!(w.board.value("t-p", "lead"), Value::Null);
    quiet_containers(&mut w);

    w.later();
    w.board.edit("t-p", "containerStatus", json!("completed"));
    w.board.edit("t-p", "lead", json!(WYAT));
    let s = w.containers(false);
    assert_eq!(s.pushed, 1, "{s:?}");
    let now = w.tracker.containers.borrow()[&pid].values.clone();
    assert_eq!(now["state"], "completed");
    assert_eq!(now["lead"], "user-wyat");
    quiet_containers(&mut w);
}

#[test]
fn a_lead_no_mapping_names_is_never_sent() {
    let mut w = container_world();
    w.task(
        "t-p",
        json!({ "kind": "project", "title": "Launch", "lead": "human:ana" }),
    );
    w.containers(false);
    let pid = w.issue_of("t-p");
    let lead = w.tracker.containers.borrow()[&pid]
        .values
        .get("lead")
        .cloned();
    assert!(lead.as_ref().is_none_or(Value::is_null), "{lead:?}");
}

#[test]
fn a_milestones_date_and_project_cross_both_ways() {
    let mut w = container_world();
    w.task("t-p", json!({ "kind": "project", "title": "One" }));
    w.task("t-q", json!({ "kind": "project", "title": "Two" }));
    w.task(
        "t-m",
        json!({ "kind": "milestone", "title": "Beta", "parent": "t-p", "dueDate": "2027-01-15" }),
    );
    w.containers(false);
    let (pid, qid, mid) = (w.issue_of("t-p"), w.issue_of("t-q"), w.issue_of("t-m"));
    assert_eq!(
        w.tracker.containers.borrow()[&mid].values["dueDate"],
        "2027-01-15"
    );
    quiet_containers(&mut w);

    // Moved to the other project on the board: Linear follows.
    w.later();
    w.board.edit("t-m", "parent", json!("t-q"));
    let s = w.containers(false);
    assert_eq!(s.pushed, 1, "{s:?}");
    assert_eq!(
        w.tracker.containers.borrow()[&mid].project.as_deref(),
        Some(qid.as_str())
    );
    quiet_containers(&mut w);

    // Moved back and its date changed on Linear: the board follows.
    w.later();
    w.tracker.edit_container(&mid, "project", json!(pid));
    w.tracker
        .edit_container(&mid, "dueDate", json!("2027-02-01"));
    let s = w.containers(false);
    assert_eq!(s.pulled, 1, "{s:?}");
    assert_eq!(w.board.value("t-m", "parent"), "t-p");
    assert_eq!(w.board.value("t-m", "dueDate"), "2027-02-01");
    quiet_containers(&mut w);
}
