//! Lane C through the API, in process: people are invited, found by every
//! name they go by, changed and removed.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::homes::Homes;
use crate::methods::caller::operator_actor;

pub(super) struct Core {
    pub kernel: Kernel,
    _dir: tempfile::TempDir,
    folders: Vec<tempfile::TempDir>,
}

impl Core {
    pub fn new() -> Core {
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
        let mut core = Core {
            kernel,
            _dir: dir,
            folders: Vec::new(),
        };
        core.add_project("demo");
        core
    }

    pub fn add_project(&mut self, name: &str) {
        let folder = tempfile::tempdir().unwrap();
        self.call(
            "project.add",
            json!({ "path": folder.path(), "name": name }),
        );
        self.folders.push(folder);
    }

    pub fn try_call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
    }

    pub fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }
}

/// The operator as a person, known by an alias whatever `$USER` is.
pub(super) fn me(project: &str, extra: &Value) -> Value {
    let mut params = json!({
        "project": project,
        "handle": "wyat",
        "name": "Wyat Soule",
        "email": "wyat@example.com",
        "github": "wsoule",
        "linear": "lin-1",
        "aliases": [operator_actor()],
    });
    params
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    params
}

// C1, test first: `human:wyat`, `@wyat`, a GitHub login and `me` all
// resolve to the same person.
#[test]
fn every_name_and_me_find_the_same_person() {
    let core = Core::new();
    core.call("person.invite", me("demo", &json!({})));
    for who in ["human:wyat", "@wyat", "wsoule", "me", "wyat@example.com"] {
        let found = core.call("person.get", json!({ "project": "demo", "who": who }));
        assert_eq!(found["handle"], "wyat", "{who}");
        assert_eq!(found["name"], "Wyat Soule", "{who}");
    }
    let mine = core.call("person.me", json!({ "project": "demo" }));
    assert_eq!(mine["person"]["handle"], "wyat");
}

#[test]
fn an_invite_without_a_team_adds_the_person_and_makes_no_link() {
    let core = Core::new();
    let invited = core.call(
        "person.invite",
        json!({ "project": "demo", "handle": "bot", "kind": "agent", "name": "Builder" }),
    );
    assert_eq!(invited["person"]["kind"], "agent");
    assert!(invited.get("link").is_none());
    assert!(invited.get("team").is_none());
    let listed = core.call("person.list", json!({ "project": "demo" }));
    assert_eq!(listed["people"][0]["handle"], "bot");
    assert_eq!(listed["people"][0]["name"], "Builder");
    let again = core
        .try_call(
            "person.invite",
            json!({ "project": "demo", "handle": "bot" }),
        )
        .unwrap_err();
    assert_eq!(again.kind, ErrorKind::Conflict);
}

#[test]
fn a_set_changes_and_clears_fields() {
    let core = Core::new();
    core.call("person.invite", me("demo", &json!({})));
    let set = core.call(
        "person.set",
        json!({ "project": "demo", "who": "me", "name": "W. Soule", "linear": "" }),
    );
    assert_eq!(set["name"], "W. Soule");
    assert!(set.get("linear").is_none());
    assert_eq!(set["github"], "wsoule");
    let bad = core
        .try_call(
            "person.set",
            json!({ "project": "demo", "who": "wyat", "email": "nope" }),
        )
        .unwrap_err();
    assert_eq!(bad.kind, ErrorKind::InvalidParams);
}

#[test]
fn a_removed_person_is_gone_and_their_devices_are_accounted_for() {
    let core = Core::new();
    core.call(
        "person.invite",
        json!({ "project": "demo", "handle": "bob", "devices": ["d-1"] }),
    );
    let removed = core.call("person.remove", json!({ "project": "demo", "who": "bob" }));
    assert_eq!(removed["handle"], "bob");
    assert_eq!(removed["devices"][0]["device"], "d-1");
    assert_eq!(removed["devices"][0]["removed"], false);
    let listed = core.call("person.list", json!({ "project": "demo" }));
    assert_eq!(listed["people"], json!([]));
    let gone = core
        .try_call("person.get", json!({ "project": "demo", "who": "bob" }))
        .unwrap_err();
    assert_eq!(gone.kind, ErrorKind::NotFound);
}

#[test]
fn people_travel_as_collection_changes() {
    let core = Core::new();
    let mut sub = core.kernel.subscribe().unwrap();
    core.call(
        "person.invite",
        json!({ "project": "demo", "handle": "bob" }),
    );
    let event = sub.rx.try_recv().unwrap();
    assert_eq!(event.kind, "collection.changed");
    assert_eq!(event.data["kind"], "person");
    assert_eq!(event.data["id"], "bob");
}
