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

impl Core {
    /// Put every project into a team, as `project.share` would.
    fn share_all(&self) {
        self.kernel
            .write(|w| {
                w.conn().execute("UPDATE projects SET team = 't-1'", [])?;
                Ok(())
            })
            .unwrap();
    }
}

// C2, test first: a guest's `task.list` on a project they are not in is
// refused, and the project they were added to still answers.
#[test]
fn a_guest_reaches_only_the_shared_projects_they_were_added_to() {
    let mut core = Core::new();
    core.add_project("other");
    core.share_all();
    core.call(
        "person.invite",
        json!({ "project": "other", "handle": "bob" }),
    );
    core.call("person.invite", me("demo", &json!({ "role": "guest" })));
    core.call("task.list", json!({ "project": "demo" }));
    let shut = core
        .try_call("task.list", json!({ "project": "other" }))
        .unwrap_err();
    assert_eq!(shut.kind, ErrorKind::Forbidden, "{}", shut.message);
    assert!(shut.message.contains("guest"), "{}", shut.message);
    let shut = core
        .try_call("person.list", json!({ "project": "other" }))
        .unwrap_err();
    assert_eq!(shut.kind, ErrorKind::Forbidden);
}

#[test]
fn a_guests_own_projects_and_a_members_shared_ones_stay_open() {
    let mut core = Core::new();
    core.add_project("mine");
    core.call("person.invite", me("demo", &json!({ "role": "guest" })));
    // Never shared: the guest's own.
    core.call("task.list", json!({ "project": "mine" }));
    // A member of the team, not added to a shared project, still reaches it.
    let mut core = Core::new();
    core.add_project("other");
    core.share_all();
    core.call("person.invite", me("demo", &json!({})));
    core.call(
        "person.invite",
        json!({ "project": "other", "handle": "bob" }),
    );
    core.call("task.list", json!({ "project": "other" }));
}

// C2: only an owner or admin changes people once there is one.
#[test]
fn only_an_owner_or_admin_manages_people() {
    let core = Core::new();
    core.call("person.invite", me("demo", &json!({ "role": "owner" })));
    core.call(
        "person.invite",
        json!({ "project": "demo", "handle": "alice", "role": "admin" }),
    );
    core.call(
        "person.set",
        json!({ "project": "demo", "who": "me", "role": "member" }),
    );
    let mine = core.call("person.me", json!({ "project": "demo" }));
    assert_eq!(mine["role"], "member");
    assert_eq!(mine["managed"], true);
    for (method, params) in [
        (
            "person.invite",
            json!({ "project": "demo", "handle": "eve" }),
        ),
        (
            "person.remove",
            json!({ "project": "demo", "who": "alice" }),
        ),
        (
            "person.set",
            json!({ "project": "demo", "who": "me", "role": "admin" }),
        ),
        (
            "person.set",
            json!({ "project": "demo", "who": "me", "aliases": [] }),
        ),
    ] {
        let err = core.try_call(method, params.clone()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Forbidden, "{method} {params}");
    }
    // Their own name is theirs to change.
    let set = core.call(
        "person.set",
        json!({ "project": "demo", "who": "me", "name": "Wyat" }),
    );
    assert_eq!(set["name"], "Wyat");
}

#[test]
fn nobody_makes_someone_else_the_first_owner() {
    let core = Core::new();
    let err = core
        .try_call(
            "person.invite",
            json!({ "project": "demo", "handle": "mallory", "role": "owner" }),
        )
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Conflict, "{}", err.message);
}

// C3, test first: a non-member never sees a private project's tasks, and
// its people still do.
#[test]
fn a_private_project_is_shut_to_everyone_not_in_it() {
    let core = Core::new();
    core.call("person.invite", me("demo", &json!({ "role": "owner" })));
    core.call(
        "person.invite",
        json!({ "project": "demo", "handle": "bob", "role": "owner" }),
    );
    let made = core.call(
        "project.setPrivate",
        json!({ "project": "demo", "private": true }),
    );
    assert_eq!(made["private"], true);
    core.call(
        "task.create",
        json!({ "project": "demo", "title": "secret" }),
    );
    let mine = core.call("person.me", json!({ "project": "demo" }));
    assert_eq!(mine["private"], true);
    let listed = core.call("task.list", json!({ "project": "demo" }));
    assert!(listed.to_string().contains("secret"), "{listed}");
    // The operator leaves; the project is no longer theirs to see.
    core.call("person.remove", json!({ "project": "demo", "who": "me" }));
    for (method, params) in [
        ("task.list", json!({ "project": "demo" })),
        ("person.list", json!({ "project": "demo" })),
        (
            "collection.list",
            json!({ "project": "demo", "kind": "person" }),
        ),
    ] {
        let err = core.try_call(method, params).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Forbidden, "{method}");
        assert!(err.message.contains("private"), "{}", err.message);
    }
}

#[test]
fn nobody_makes_a_project_private_who_is_not_in_it() {
    let core = Core::new();
    let err = core
        .try_call(
            "project.setPrivate",
            json!({ "project": "demo", "private": true }),
        )
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Conflict, "{}", err.message);
}

#[test]
fn only_the_core_itself_asks_person_me_by_id() {
    let core = Core::new();
    let id = core.call("project.list", json!({}))["projects"][0]["id"].clone();
    let err = core
        .kernel
        .call(
            Caller::new(Transport::Socket),
            "person.me",
            json!({ "id": id }),
        )
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams, "{}", err.message);
    let by_name = core
        .kernel
        .call(
            Caller::new(Transport::Socket),
            "person.me",
            json!({ "project": "demo" }),
        )
        .unwrap();
    assert_eq!(by_name["directory"], false);
}
