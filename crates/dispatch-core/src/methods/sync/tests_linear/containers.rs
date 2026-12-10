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
