//! Lane G through the API, in process.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::homes::Homes;

struct Core {
    kernel: Kernel,
    _dir: tempfile::TempDir,
    folder: tempfile::TempDir,
}

impl Core {
    fn new() -> Core {
        let dir = tempfile::tempdir().unwrap();
        let homes = Arc::new(Homes::new(dir.path().join("projects")));
        let info = kernel::CoreInfo {
            name: "test".into(),
            version: "0".into(),
            session: "test".into(),
        };
        let kernel = Kernel::in_memory(
            info,
            crate::methods::table_with(homes),
            EventConfig::default(),
        )
        .unwrap();
        let folder = tempfile::tempdir().unwrap();
        let core = Core {
            kernel,
            _dir: dir,
            folder,
        };
        core.call(
            "project.add",
            json!({ "path": core.folder.path(), "name": "demo" }),
        );
        core
    }

    fn try_call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    fn make(&self, title: &str, kind: &str, parent: Option<&str>) -> String {
        let made = self.call(
            "task.create",
            json!({ "project": "demo", "title": title, "kind": kind, "parent": parent }),
        );
        made["task"]["id"].as_str().unwrap().to_owned()
    }
}

// G1, test first: a project has its own status, lead and members; a status
// from the issue workflow is refused.
#[test]
fn a_project_has_its_own_status_lead_and_members() {
    let core = Core::new();
    let p = core.make("Onboarding", "project", None);
    let set = core.call(
        "container.set",
        json!({ "project": "demo", "id": p, "status": "started", "lead": "@bob", "members": ["@bob"] }),
    );
    assert_eq!(set["kind"], "project");
    assert_eq!(set["status"], "started");
    assert_eq!(set["lead"], "@bob");
    let wrong = core
        .try_call(
            "container.set",
            json!({ "project": "demo", "id": p, "status": "in progress" }),
        )
        .unwrap_err();
    assert_eq!(wrong.kind, ErrorKind::InvalidParams, "{}", wrong.message);
    let got = core.call("container.get", json!({ "project": "demo", "id": p }));
    assert_eq!(got["status"], "started");
    assert_eq!(got["members"], json!(["@bob"]));
}

// G2, test first: an update's health becomes the container's; only a
// schedule makes one late.
#[test]
fn an_update_sets_the_containers_health() {
    let core = Core::new();
    let p = core.make("Onboarding", "project", None);
    let posted = core.call(
        "update.post",
        json!({ "project": "demo", "container": p, "health": "atRisk", "body": "slipping" }),
    );
    let id = posted["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("u-"), "{id}");
    let got = core.call("container.get", json!({ "project": "demo", "id": p }));
    assert_eq!(got["health"], "atRisk");
    core.call(
        "update.edit",
        json!({ "project": "demo", "id": id, "health": "onTrack" }),
    );
    let list = core.call("update.list", json!({ "project": "demo", "container": p }));
    assert_eq!(list["health"], "onTrack");
    assert_eq!(list["updates"][0]["edited"], true);
    let late = core.call("update.late", json!({ "project": "demo" }));
    assert_eq!(late["late"], json!([]));
    core.call("update.delete", json!({ "project": "demo", "id": id }));
    let list = core.call("update.list", json!({ "project": "demo", "container": p }));
    assert_eq!(list, json!({ "updates": [] }));
}

// G3, test first: initiatives nest and roll progress up.
#[test]
fn initiatives_nest_and_roll_progress_up() {
    let core = Core::new();
    let top = core.make("Grow", "initiative", None);
    let sub = core.make("Retain", "initiative", Some(&top));
    let project = core.make("Onboarding", "project", Some(&sub));
    core.make("Welcome email", "task", Some(&project));
    core.make("Tour", "task", Some(&project));
    let set = core.call(
        "container.set",
        json!({ "project": "demo", "id": top, "status": "active", "lead": "@ann" }),
    );
    assert_eq!(set["kind"], "initiative");
    let trees = core.call("initiative.tree", json!({ "project": "demo" }));
    let tree = &trees["initiatives"][0];
    assert_eq!(tree["id"], top.as_str());
    assert_eq!(tree["progress"]["total"], 2);
    assert_eq!(tree["children"][0]["id"], sub.as_str());
    assert_eq!(tree["children"][0]["projects"], json!([project]));
    let missing = core
        .try_call(
            "initiative.tree",
            json!({ "project": "demo", "id": project }),
        )
        .unwrap_err();
    assert_eq!(missing.kind, ErrorKind::NotFound);
}
