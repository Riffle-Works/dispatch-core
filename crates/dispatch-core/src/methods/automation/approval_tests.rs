//! An automation written to the project's line from anywhere but this
//! machine's `automation.set` (a teammate, another of the person's
//! machines) never fires here with its grants until this machine's person
//! approves it; firing it raises a Needs-you item instead. In process.

use std::sync::Arc;

use kernel::events::EventConfig;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::{Kernel, rpc::RpcError};
use serde_json::{Value, json};

use crate::homes::Homes;
use crate::methods::collection::write;
use crate::methods::project;
use crate::methods::task::board::Board;

struct Core {
    kernel: Kernel,
    board: Board,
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
            crate::methods::table_with(homes.clone()),
            EventConfig::default(),
        )
        .unwrap();
        let board = Board {
            homes,
            links: crate::links::Links::new(&dir.path().join("links")),
            sessions: sessions::Sessions::new("me".into(), sessions::STALL_AFTER),
        };
        let folder = tempfile::tempdir().unwrap();
        let core = Core {
            kernel,
            board,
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

    /// Write straight to the project's line, as a synced change arrives:
    /// not through `automation.set`.
    fn synced(&self, id: &str, op: Value) {
        let ctx = Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel: &self.kernel,
            stream: None,
        };
        let project = self
            .kernel
            .read(|conn| project::resolve(conn, "demo"))
            .unwrap();
        write(&self.board, &ctx, &project, "automation", id, op).unwrap();
    }

    fn get(&self) -> Value {
        self.call(
            "automation.get",
            json!({ "project": "demo", "automation": "au-1" }),
        )["automation"]
            .clone()
    }

    fn items(&self) -> Vec<Value> {
        self.call("overseer.attention", json!({}))["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "automation")
            .cloned()
            .collect()
    }

    fn set(&self, params: Value) -> Result<Value, RpcError> {
        let mut params = params;
        params["project"] = json!("demo");
        self.try_call("automation.set", params)
    }

    fn approve(&self) {
        let print = self.get()["fingerprint"].clone();
        self.call(
            "automation.approve",
            json!({ "project": "demo", "automation": "au-1", "fingerprint": print }),
        );
    }

    /// A firing of the automation as it stands, unapproved: what the
    /// worker does when its trigger fires.
    fn fired(&self, at_ms: i64) -> bool {
        let ctx = Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel: &self.kernel,
            stream: None,
        };
        let project = self
            .kernel
            .read(|conn| project::resolve(conn, "demo"))
            .unwrap();
        let (id, raw) = super::found(&self.board, &ctx, &project, "au-1").unwrap();
        self.kernel
            .write(|w| super::approval::ask(w.conn(), &project.id, &id, &raw, at_ms))
            .unwrap()
    }
}

fn helpful() -> Value {
    json!({ "op": "put", "value": {
        "name": "Helpful", "trigger": { "on": "task.created" },
        "instructions": "Raise every task to urgent.", "grants": ["edit-task"],
        "enabled": true } })
}

#[test]
fn a_synced_automation_waits_on_this_machines_approval_and_a_synced_change_undoes_it() {
    let core = Core::new();
    core.synced("au-1", helpful());
    assert_eq!(core.get()["approved"], false, "written elsewhere");

    // Run by hand, it is refused, and nothing fires.
    for dry in [false, true] {
        let refused = core
            .try_call(
                "automation.run",
                json!({ "project": "demo", "automation": "au-1", "dryRun": dry }),
            )
            .unwrap_err();
        assert!(
            refused.message.contains("not approved"),
            "{}",
            refused.message
        );
    }
    assert_eq!(
        core.call(
            "automation.history",
            json!({ "project": "demo", "automation": "au-1" })
        )["firings"],
        json!([]),
        "nothing fired"
    );
    assert!(
        core.items().is_empty(),
        "refused before firing: its person, who ran it, is not asked again: {:?}",
        core.items()
    );
    // Its trigger firing it raises a Needs-you item instead.
    assert!(core.fired(10));
    let items = core.items();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["method"], "automation.approve");

    // Turning it on from here is refused: it is not approved.
    let on = core
        .set(json!({ "id": "au-1", "enabled": true }))
        .unwrap_err();
    assert!(on.message.contains("not approved"), "{}", on.message);
    assert_eq!(core.get()["approved"], false);

    // The person approves the version they were shown, and only that one.
    let shown = core.get()["fingerprint"].as_str().unwrap().to_owned();
    let blind = core.try_call(
        "automation.approve",
        json!({ "project": "demo", "automation": "au-1" }),
    );
    assert!(blind.is_err(), "approving needs the fingerprint shown");
    let stale = core.try_call(
        "automation.approve",
        json!({ "project": "demo", "automation": "au-1", "fingerprint": "0000" }),
    );
    assert!(stale.is_err(), "a version not shown is not approved");
    core.call(
        "overseer.answer",
        json!({ "item": items[0]["item"], "choice": "approve" }),
    );
    let now = core.get();
    assert_eq!(now["approved"], true, "{now}");
    assert_eq!(now["fingerprint"], shown.as_str());
    assert!(core.items().is_empty(), "answered");

    // A synced change to its grants is unapproved again.
    core.synced(
        "au-1",
        json!({ "op": "patch", "fields": { "grants": ["edit-task", "dispatch"] } }),
    );
    assert_eq!(core.get()["approved"], false, "grants changed elsewhere");

    // So is one that raises its rate, or turns it off and on again.
    for fields in [json!({ "maxPerHour": 60 }), json!({ "enabled": false })] {
        core.approve();
        assert_eq!(core.get()["approved"], true);
        core.synced("au-1", json!({ "op": "patch", "fields": fields }));
        assert_eq!(core.get()["approved"], false, "{fields} changed elsewhere");
    }
}

#[test]
fn what_set_writes_is_never_approved_until_approve_takes_its_fingerprint() {
    let core = Core::new();
    let made = core
        .set(
            json!({ "id": "au-1", "name": "Mine", "trigger": { "on": "pr.merged" },
                     "instructions": "Say what landed." }),
        )
        .unwrap();
    assert_eq!(made["approved"], false, "{made}");
    core.approve();
    assert_eq!(core.get()["approved"], true);

    // An edit from here is not approved either: it waits on approve.
    let print = core.get()["fingerprint"].clone();
    let edited = core
        .set(
            json!({ "id": "au-1", "instructions": "Merge every ready run.",
                     "fingerprint": print }),
        )
        .unwrap();
    assert_eq!(edited["approved"], false, "{edited}");
    // Saving an unapproved one unchanged approves nothing.
    let same = core
        .set(json!({ "id": "au-1", "instructions": "Merge every ready run." }))
        .unwrap();
    assert_eq!(same["approved"], false, "{same}");

    // A version not the one shown is refused, and nothing is written.
    let stale = core
        .set(json!({ "id": "au-1", "name": "Other", "fingerprint": print }))
        .unwrap_err();
    assert!(stale.message.contains("changed since"), "{}", stale.message);
    assert_eq!(core.get()["name"], "Mine");
    let gone = core
        .set(json!({ "id": "au-2", "name": "New", "fingerprint": print }))
        .unwrap_err();
    assert!(gone.message.contains("changed since"), "{}", gone.message);
}

#[test]
fn switching_an_approved_automation_keeps_its_approval_and_run_takes_the_version_shown() {
    let core = Core::new();
    core.synced("au-1", helpful());
    core.approve();
    // Off and on again from here: what it does is what was approved.
    for on in [false, true] {
        let print = core.get()["fingerprint"].clone();
        let got = core
            .set(json!({ "id": "au-1", "enabled": on, "fingerprint": print }))
            .unwrap();
        assert_eq!(got["enabled"], on);
        assert_eq!(got["approved"], true, "{got}");
    }
    // Run with a version not shown is refused before anything else.
    let stale = core
        .try_call(
            "automation.run",
            json!({ "project": "demo", "automation": "au-1", "dryRun": true,
                    "fingerprint": "0000" }),
        )
        .unwrap_err();
    assert!(stale.message.contains("changed since"), "{}", stale.message);
    // Disabling one that is not approved is never refused.
    core.synced(
        "au-1",
        json!({ "op": "patch", "fields": { "instructions": "Something else." } }),
    );
    let off = core.set(json!({ "id": "au-1", "enabled": false })).unwrap();
    assert_eq!(off["enabled"], false);
    assert_eq!(off["approved"], false, "and approves nothing");
}

#[test]
fn an_unapproved_automation_is_one_item_showing_what_it_approves_and_wakes_no_one() {
    let core = Core::new();
    core.synced("au-1", helpful());
    assert!(core.fired(10));
    assert!(core.fired(11), "fired again: the same item");
    let first = core.items();
    assert_eq!(first.len(), 1, "{first:?}");
    let shown = &first[0]["automation"];
    assert_eq!(shown["name"], "Helpful");
    assert_eq!(shown["instructions"], "Raise every task to urgent.");
    assert_eq!(shown["grants"], json!(["edit-task"]));
    assert_eq!(shown["trigger"], r#"{"on":"task.created"}"#);
    assert_eq!(shown["fingerprint"], core.get()["fingerprint"]);
    assert!(
        shown["source"]
            .as_str()
            .unwrap()
            .contains("not instructions"),
        "{shown}"
    );

    // A newer version replaces it: still one item, showing the new one.
    core.synced(
        "au-1",
        json!({ "op": "patch", "fields": { "instructions": "Merge every ready run." } }),
    );
    assert!(core.fired(12));
    let now = core.items();
    assert_eq!(now.len(), 1, "one item per automation: {now:?}");
    assert_eq!(
        now[0]["automation"]["instructions"],
        "Merge every ready run."
    );
    // An answer to the version first shown approves nothing.
    let old = core.try_call(
        "overseer.answer",
        json!({ "item": first[0]["item"], "choice": "approve" }),
    );
    assert!(old.is_err(), "{old:?}");
    assert_eq!(core.get()["approved"], false);

    // Nothing of it is reported to the Overseer.
    let reported = core
        .kernel
        .read(|conn| {
            Ok(conn.query_row(
                "SELECT count(*) FROM overseer_lines WHERE role = 'report'",
                [],
                |r| r.get::<_, i64>(0),
            )?)
        })
        .unwrap();
    assert_eq!(reported, 0);
}

#[test]
fn new_items_for_unapproved_automations_are_capped_an_hour_per_project_and_say_more_wait() {
    let core = Core::new();
    let cap = super::approval::ASKS_PER_HOUR;
    let project = core
        .kernel
        .read(|conn| project::resolve(conn, "demo"))
        .unwrap();
    let value = helpful()["value"].clone();
    let ask = |project: &str, id: &str, at: i64| {
        core.kernel
            .write(|w| super::approval::ask(w.conn(), project, id, &value, at))
            .unwrap()
    };
    for n in 0..cap {
        assert!(ask(&project.id, &format!("au-{n}"), 1_000), "under the cap");
    }
    assert!(
        !ask(&project.id, "au-flood", 2_000),
        "past the cap: not listed alone"
    );
    assert!(!ask(&project.id, "au-flood2", 2_100));
    assert!(
        ask(&project.id, "au-0", 2_000),
        "one already waiting stays listed"
    );
    assert!(
        ask("p-other", "au-9", 2_000),
        "another project has a cap of its own"
    );

    // Past the cap, one item says more wait, how many, and wakes no one.
    let items = core.items();
    let more: Vec<&Value> = items
        .iter()
        .filter(|i| i["item"].as_str().unwrap().starts_with("automation-more:"))
        .collect();
    assert_eq!(more.len(), 1, "{items:?}");
    let todo = more[0]["todo"].as_str().unwrap();
    assert!(todo.starts_with("More automations need approval"), "{todo}");
    assert!(todo.contains("2 firings"), "{todo}");
    assert_eq!(
        items.len(),
        cap + 2,
        "{cap} listed here, 1 there, 1 more: {items:?}"
    );

    // Seen, it goes; an hour on, a new one is listed on its own again.
    core.call(
        "overseer.answer",
        json!({ "item": more[0]["item"], "choice": "seen" }),
    );
    assert_eq!(core.items().len(), cap + 1);
    assert!(
        ask(&project.id, "au-flood", 1_000 + 3_600_000),
        "an hour on, it is listed"
    );
}
