//! Passes: the person's edits, labels, projects and milestones.

use super::*;

#[test]
fn a_persons_own_edits_go_out_with_their_token_and_the_rest_with_the_apps() {
    let mut w = World::linked();
    w.task("t-a", json!({}));
    w.board
        .tasks
        .get_mut("t-a")
        .unwrap()
        .authors
        .insert("title".into(), WYAT.into());
    let s = w.pass_as(Some("wyat"));
    let issue = w.issue_of("t-a");
    assert_eq!((s.created_remote, s.as_person), (1, 1), "{s:?}");
    assert_eq!(
        w.tracker.editor(&issue, "title").as_deref(),
        Some("wyat"),
        "made as the person"
    );

    w.later();
    w.board.edit_as("t-a", "title", json!("Renamed"), WYAT);
    w.board
        .edit_as("t-a", "priority", json!("high"), "agent:claude");
    let s = w.pass_as(Some("wyat"));
    assert_eq!((s.pushed, s.as_person), (1, 1), "{s:?}");
    assert_eq!(w.tracker.editor(&issue, "title").as_deref(), Some("wyat"));
    assert_eq!(
        w.tracker.editor(&issue, "priority").as_deref(),
        Some("app"),
        "an agent's edit is the app's"
    );
    let quiet = w.pass_as(Some("wyat"));
    assert_eq!(
        (quiet.pulled, quiet.pushed),
        (0, 0),
        "both writes' echoes are dropped: {quiet:?}"
    );

    // Without a signed-in person, the same edit goes as the app.
    w.later();
    w.board.edit_as("t-a", "title", json!("Again"), WYAT);
    w.pass_as(None);
    assert_eq!(w.tracker.editor(&issue, "title").as_deref(), Some("app"));

    // A token Linear refuses falls back to the app's, and says so.
    w.later();
    w.board.edit_as("t-a", "title", json!("Once more"), WYAT);
    w.tracker.refuse.borrow_mut().insert("wyat".into());
    let s = w.pass_as(Some("wyat"));
    assert_eq!(w.tracker.value(&issue, "title"), "Once more");
    assert_eq!(w.tracker.editor(&issue, "title").as_deref(), Some("app"));
    assert!(
        s.errors
            .iter()
            .any(|e| e.contains("refused the signed-in person's token")),
        "{s:?}"
    );
}

#[test]
fn a_label_linear_lacks_is_made_once_and_labels_round_trip_without_echoes() {
    let mut w = World::linked();
    w.mapping.create_labels = true;
    w.tracker.labels.borrow_mut().insert("bug".into());
    w.task("t-a", json!({ "labels": ["Web", "bug"] }));
    let s = w.pass(false);
    let issue = w.issue_of("t-a");
    assert_eq!(s.created_labels, vec!["web".to_owned()], "{s:?}");
    assert_eq!(w.tracker.value(&issue, "labels"), json!(["bug", "web"]));

    w.later();
    w.tracker
        .edit(&issue, "labels", json!(["bug", "ui", "web"]));
    let s = w.pass(false);
    assert_eq!(s.pulled, 1, "{s:?}");
    assert_eq!(w.board.value("t-a", "labels"), json!(["bug", "ui", "web"]));
    let quiet = w.pass(false);
    assert_eq!((quiet.pulled, quiet.pushed), (0, 0), "{quiet:?}");

    w.later();
    w.board.edit("t-a", "labels", json!(["bug", "docs"]));
    let s = w.pass(false);
    assert_eq!(
        (s.pushed, s.created_labels.clone()),
        (1, vec!["docs".to_owned()])
    );
    let quiet = w.pass(false);
    assert_eq!(
        (quiet.pulled, quiet.pushed),
        (0, 0),
        "the push's echo is dropped: {quiet:?}"
    );
    let ensured = w
        .tracker
        .calls
        .borrow()
        .iter()
        .filter(|c| *c == "ensure_labels")
        .count();
    assert_eq!(ensured, 2, "labels are checked only when they are sent");
}

#[test]
fn projects_and_milestones_cross_both_ways_and_issues_keep_their_place() {
    let mut w = World::linked();
    w.mapping.containers = true;
    let old = w
        .tracker
        .open_container(ContainerKind::Project, "Old", None);
    assert!(w.containers(false).baseline);
    assert!(
        w.board.tasks.is_empty(),
        "the first look links and copies nothing: {old}"
    );

    // A project made in Linear comes to the board, once.
    w.later();
    let pid = w
        .tracker
        .open_container(ContainerKind::Project, "Launch", None);
    let s = w.containers(false);
    assert_eq!(s.created_local, 1, "{s:?}");
    let project = w
        .board
        .tasks
        .values()
        .find(|t| t.fields["title"] == "Launch")
        .unwrap()
        .id
        .clone();
    assert_eq!(w.board.value(&project, "kind"), "project");
    assert_eq!(
        w.board.value(&project, "external"),
        format!("linear-project:{pid}")
    );
    assert_eq!(
        w.containers(false),
        ContainerSummary::default(),
        "nothing more"
    );

    // An issue in that project lands under it.
    w.later();
    let issue = w.tracker.open(values(json!({
        "title": "Ship", "status": "Todo", "container": { "project": pid, "milestone": null }
    })));
    w.pass(false);
    let task = w
        .board
        .tasks
        .values()
        .find(|t| t.fields["title"] == "Ship")
        .unwrap()
        .id
        .clone();
    assert_eq!(
        w.board.value(&task, "parent"),
        Value::from(project.as_str())
    );

    // A milestone made on the board goes to Linear inside the project.
    w.task(
        "t-m",
        json!({ "kind": "milestone", "title": "Beta", "parent": project }),
    );
    let s = w.containers(false);
    assert_eq!(s.created_remote, 1, "{s:?}");
    let mid = w.issue_of("t-m");
    assert_eq!(
        w.tracker.containers.borrow()[&mid].project.as_deref(),
        Some(pid.as_str())
    );

    // Moving the task into the milestone moves the issue.
    w.later();
    w.board.edit(&task, "milestone", json!("t-m"));
    let s = w.pass(false);
    assert_eq!(s.pushed, 1, "{s:?}");
    assert_eq!(
        w.tracker.value(&issue, "container"),
        json!({ "project": pid, "milestone": mid })
    );

    // A rename in Linear comes back; the push's echo does not.
    w.later();
    w.tracker.edit_container(&pid, "title", json!("Launch v2"));
    let s = w.containers(false);
    assert_eq!(s.pulled, 1, "{s:?}");
    assert_eq!(w.board.value(&project, "title"), "Launch v2");
    w.later();
    w.board.edit(&project, "body", json!("Why we ship"));
    let s = w.containers(false);
    assert_eq!(s.pushed, 1, "{s:?}");
    assert_eq!(
        w.tracker.containers.borrow()[&pid].values["body"],
        "Why we ship"
    );
    let quiet = w.containers(false);
    assert_eq!((quiet.pulled, quiet.pushed), (0, 0), "{quiet:?}");
    let quiet = w.pass(false);
    assert_eq!((quiet.pulled, quiet.pushed), (0, 0), "{quiet:?}");
}
