//! What a person asks for: export, coverage, capacity, import.

use super::*;

#[test]
fn an_export_sends_only_what_was_asked_and_stops_at_the_cap() {
    let mut w = World::new_unlinked();
    for n in 0..248 {
        w.tracker
            .open(values(json!({ "title": format!("existing {n}") })));
    }
    for id in ["t-a", "t-b", "t-c", "t-d"] {
        w.task(id, json!({}));
    }
    w.task("t-done", json!({ "status": "landed" }));
    w.task("t-pr", json!({ "derivedFrom": "github-pull:4" }));
    assert!(w.pass(false).baseline, "linking sends none of them");
    assert_eq!(w.pass(false).created_remote, 0);
    let cap = export::capacity(&w.tracker.counts().unwrap(), None);
    assert_eq!((cap.limit, cap.room), (Some(250), Some(2)));
    let ask: Vec<String> = ["t-a", "t-b", "t-c", "t-done", "t-pr", "t-zz"]
        .map(String::from)
        .to_vec();
    let tasks: Vec<_> = w.board.tasks.values().cloned().collect();
    let plan = export::plan(
        &tasks,
        Provider::Linear,
        &w.model,
        Some(&ask),
        Scope::Open,
        false,
        cap.room,
    );
    assert_eq!(plan.issues, vec!["t-a", "t-b"]);
    let reasons: Vec<(&str, &str)> = plan
        .left
        .iter()
        .map(|l| (l.task.as_str(), l.reason.as_str()))
        .collect();
    assert_eq!(
        reasons,
        vec![
            ("t-zz", "notFound"),
            ("t-c", "atCapacity"),
            ("t-done", "finished"),
            ("t-pr", "derived")
        ]
    );
    let now = w.now();
    let s = Pass {
        local: &mut w.board,
        tracker: &w.tracker,
        model: &w.model,
        mapping: &w.mapping,
        state: &mut w.state,
        now_ms: now,
        person: None,
    }
    .export(&plan.issues);
    assert_eq!(s.created_remote, 2, "{s:?}");
    assert!(
        w.board.value("t-c", "external").is_null() && w.board.value("t-d", "external").is_null()
    );
    assert_eq!(w.tracker.issues.borrow().len(), 250);
    assert_eq!(
        export::capacity(&w.tracker.counts().unwrap(), None).room,
        Some(0)
    );
    let s = w.pass(false);
    assert_eq!(
        s.created_remote, 0,
        "what was not asked stays on the board: {s:?}"
    );
}

#[test]
fn coverage_says_exactly_what_is_mirrored_and_why_the_rest_is_not() {
    let mut w = World::new_unlinked();
    w.task("t-old", json!({ "title": "Old" }));
    w.task(
        "t-linked",
        json!({ "title": "Linked", "external": "linear:0000000a-0000-4000-8000-000000000000" }),
    );
    w.task(
        "t-proj",
        json!({ "title": "Proj", "kind": "project", "external": "linear-project:c1" }),
    );
    w.task(
        "t-pr",
        json!({ "title": "PR", "derivedFrom": "github-pull:1" }),
    );
    w.task(
        "t-bad",
        json!({ "title": "Bad", "external": "linear:not a uuid" }),
    );
    w.task("t-init", json!({ "title": "Init", "kind": "initiative" }));
    assert!(w.pass(false).baseline);
    w.task("t-new", json!({ "title": "New" }));
    let tasks: Vec<_> = w.board.tasks.values().cloned().collect();
    let c = export::coverage(&tasks, Provider::Linear, &w.state, true);
    let row = |task: &str, title: &str, reason: &str| Left {
        task: task.into(),
        title: title.into(),
        reason: reason.into(),
    };
    assert_eq!(
        c,
        Coverage {
            total: 6,
            linked: 2,
            not_linked: 4,
            derived: 1,
            by_kind: [("project".into(), 1), ("task".into(), 1)].into(),
            unlinked: vec![
                row("t-bad", "Bad", "badLink"),
                row("t-init", "Init", "container"),
                row("t-old", "Old", "heldBack"),
                row("t-new", "New", "pending"),
            ],
            unmapped: Vec::new(),
        }
    );
}

#[test]
fn a_task_made_in_the_links_own_millisecond_is_held_back() {
    let mut w = World::new_unlinked();
    let link_ms = w.now();
    w.task(
        "t-same",
        json!({ "created": integrate::engine::iso(link_ms) }),
    );
    let linking = Pass {
        local: &mut w.board,
        tracker: &w.tracker,
        model: &w.model,
        mapping: &w.mapping,
        state: &mut w.state,
        now_ms: link_ms,
        person: None,
    }
    .run(false);
    assert!(linking.baseline);
    assert_eq!(w.pass(false).created_remote, 0, "linking sends nothing");
    let tasks: Vec<_> = w.board.tasks.values().cloned().collect();
    let c = export::coverage(&tasks, Provider::Linear, &w.state, false);
    assert_eq!(c.unlinked[0].reason, "heldBack", "{c:?}");
}

#[test]
fn capacity_matches_the_counts_it_was_given() {
    let counts = Counts {
        teams: vec![
            TeamCount {
                id: "a".into(),
                name: "Eng".into(),
                active: 180,
                completed: 40,
                canceled: 5,
            },
            TeamCount {
                id: "b".into(),
                name: "Ops".into(),
                active: 50,
                completed: 10,
                canceled: 0,
            },
        ],
        free: Some(true),
        truncated: false,
    };
    let c = export::capacity(&counts, None);
    assert_eq!(
        (c.active, c.limit, c.room, c.archivable),
        (230, Some(250), Some(20), 55)
    );
    assert_eq!(c.plan, "free");
    let paid = export::capacity(
        &Counts {
            free: Some(false),
            ..counts.clone()
        },
        None,
    );
    assert_eq!(
        (paid.plan.as_str(), paid.limit, paid.room),
        ("paid", None, None)
    );
    let unknown = export::capacity(
        &Counts {
            free: None,
            ..counts
        },
        Some(240),
    );
    assert_eq!((unknown.plan.as_str(), unknown.room), ("unknown", Some(10)));
}

#[test]
fn an_import_makes_each_issue_a_task_once() {
    let mut w = World::new_unlinked();
    for title in ["One", "Two", "Gone"] {
        w.tracker
            .open(values(json!({ "title": title, "status": "Todo" })));
    }
    let gone = w
        .tracker
        .issues
        .borrow()
        .values()
        .find(|i| i.values["title"] == "Gone")
        .unwrap()
        .id
        .clone();
    w.tracker
        .issues
        .borrow_mut()
        .get_mut(&gone)
        .unwrap()
        .archived = true;
    let s = w.import();
    assert_eq!(
        s.created_local, 2,
        "archived issues are not imported: {s:?}"
    );
    assert_eq!(s.created_remote + s.pushed, 0, "an import sends nothing");
    let again = w.import();
    assert_eq!(again.created_local, 0, "{again:?}");
    assert_eq!(w.board.tasks.len(), 2);
    let quiet = w.pass(false);
    assert_eq!(
        (quiet.created_local, quiet.created_remote, quiet.pulled),
        (0, 0, 0),
        "{quiet:?}"
    );
}
