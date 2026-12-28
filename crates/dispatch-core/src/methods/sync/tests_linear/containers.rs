//! A project's status and lead live in the board's container record, not
//! on the task; through the real board they still reach Linear and back.

use super::*;

fn project_of(core: &Core) -> String {
    let made = core.call(
        "task.create",
        json!({ "project": "p", "title": "Launch", "kind": "project" }),
    );
    made["task"]["id"].as_str().unwrap().to_owned()
}

fn container(core: &Core, id: &str) -> Value {
    core.call("container.get", json!({ "project": "p", "id": id }))
}

#[test]
fn a_projects_status_and_lead_cross_through_the_board() {
    let core = Core::new();
    core.call(
        "integrate.connect",
        json!({
            "project": "p", "provider": "linear", "token": "test-token", "team": "6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a",
            "states": ["Todo", "In Progress", "Done"],
            "statuses": { "ready": "Todo", "working": "In Progress", "landed": "Done" },
            "people": { "@bob": "user-bob" },
        }),
    );
    let linear = fake();
    assert!(core.pass(&linear, None).baseline);
    let project = project_of(&core);
    core.call(
        "container.set",
        json!({ "project": "p", "id": project, "status": "started", "lead": "@bob" }),
    );
    let s = core.pass(&linear, None);
    assert_eq!(s.containers.as_ref().unwrap().created_remote, 1, "{s:?}");
    let pid = core.issue_of(&project);
    let pid = pid
        .split_once(':')
        .map_or(pid.as_str(), |(_, id)| id)
        .to_owned();
    let sent = linear.containers.borrow()[&pid].values.clone();
    assert_eq!(sent["state"], "started");
    assert_eq!(sent["lead"], "user-bob");

    Core::later(&linear);
    linear.edit_container(&pid, "state", json!("paused"));
    linear.edit_container(&pid, "lead", Value::Null);
    let s = core.pass(&linear, None);
    assert_eq!(s.containers.as_ref().unwrap().pulled, 1, "{s:?}");
    let got = container(&core, &project);
    assert_eq!(got["status"], "paused");
    assert!(got["lead"].is_null(), "{got}");
    assert_eq!(
        core.field(&project, "title"),
        "Launch",
        "the task itself is untouched"
    );

    Core::later(&linear);
    core.call(
        "container.set",
        json!({ "project": "p", "id": project, "status": "completed" }),
    );
    let s = core.pass(&linear, None);
    assert_eq!(s.containers.as_ref().unwrap().pushed, 1, "{s:?}");
    assert_eq!(
        linear.containers.borrow()[&pid].values["state"],
        "completed"
    );
}

#[test]
fn a_pass_brings_an_initiative_onto_the_board_with_its_status_and_projects() {
    let core = Core::new();
    core.call(
        "integrate.connect",
        json!({
            "project": "p", "provider": "linear", "token": "test-token", "team": "6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a",
            "states": ["Todo", "In Progress", "Done"],
            "statuses": { "ready": "Todo", "working": "In Progress", "landed": "Done" },
        }),
    );
    let linear = fake();
    assert!(core.pass(&linear, None).baseline);
    let launch = project_of(&core);
    core.pass(&linear, None);
    let pid = core.issue_of(&launch);
    let pid = pid
        .split_once(':')
        .map_or(pid.as_str(), |(_, id)| id)
        .to_owned();
    *linear.initiatives.borrow_mut() = vec![
        Initiative {
            id: "in-1".into(),
            name: "Grow".into(),
            ..Initiative::default()
        },
        Initiative {
            id: "in-2".into(),
            name: "First sale".into(),
            projects: vec![pid],
            parent: Some("in-1".into()),
            status: Some("Active".into()),
            ..Initiative::default()
        },
    ];
    // Read a moment ago: a pass asked for by hand looks again.
    let mut linked = core.linked();
    linked.state.initiatives_at_ms = None;
    core.kernel
        .write(|w| super::store::finish(w.conn(), &linked, &Summary::default(), 0))
        .unwrap();
    let s = core.pass(&linear, None);
    assert_eq!(s.errors, Vec::<String>::new());
    assert_eq!(s.containers.as_ref().unwrap().created_local, 2, "{s:?}");

    let seen = core.call("planning.progress", json!({ "project": "p" }));
    let of = |title: &str| {
        seen["containers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["title"] == title)
            .unwrap_or_else(|| panic!("no {title} in {seen}"))
            .clone()
    };
    let sale = of("First sale");
    assert_eq!(sale["kind"], "initiative");
    assert_eq!(sale["state"], "started");
    assert_eq!(of("Launch")["initiative"], sale["id"]);
    let sale = sale["id"].as_str().unwrap();
    assert_eq!(core.field(sale, "parent"), of("Grow")["id"]);
    assert_eq!(container(&core, sale)["status"], "active");
}
