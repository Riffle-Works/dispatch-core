//! Lane E through the API, in process. A teammate's changes are written
//! straight to the project's log as them, since every in-process call is
//! the operator.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use crate::homes::Homes;
use crate::methods::caller::operator_actor;

struct Core {
    kernel: Kernel,
    homes: Arc<Homes>,
    project: String,
    n: u32,
    _dir: tempfile::TempDir,
    _folder: tempfile::TempDir,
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
        let folder = tempfile::tempdir().unwrap();
        let made = kernel
            .call(
                Caller::new(Transport::InProcess),
                "project.add",
                json!({ "path": folder.path(), "name": "demo" }),
            )
            .unwrap();
        Core {
            kernel,
            homes,
            project: made["id"].as_str().unwrap().to_owned(),
            n: 0,
            _dir: dir,
            _folder: folder,
        }
    }

    fn try_call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    fn task(&self, title: &str) -> String {
        let made = self.call("task.create", json!({ "project": "demo", "title": title }));
        made["task"]["id"].as_str().unwrap().to_owned()
    }

    /// Write a command to the log as someone else.
    fn as_teammate(&mut self, actor: &str, command: Value) {
        self.n += 1;
        let command: home::Command = serde_json::from_value(command).unwrap();
        let cid = format!("mate-{}", self.n);
        self.homes
            .with(&self.project, |log| {
                log.submit(&cid, actor, kernel::now_ms(), &command)?;
                Ok(())
            })
            .unwrap();
    }

    fn inbox(&self, params: Value) -> Value {
        self.call("notification.list", params)
    }
}

fn kinds(inbox: &Value) -> Vec<String> {
    inbox["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["kind"].as_str().unwrap().to_owned())
        .collect()
}

// E1, test first: the creator follows; anyone may stop or start.
#[test]
fn following_a_task_by_hand_and_without_asking() {
    let core = Core::new();
    let t = core.task("ship");
    let me = operator_actor();
    let subs = core.call("task.subscribers", json!({ "project": "demo", "id": t }));
    assert_eq!(subs["subscribers"], json!([me]));
    let subs = core.call("task.unsubscribe", json!({ "project": "demo", "id": t }));
    assert_eq!(subs["subscribers"], json!([]));
    let subs = core.call(
        "task.subscribe",
        json!({ "project": "demo", "id": t, "who": "@dan" }),
    );
    assert_eq!(subs["subscribers"], json!(["human:dan"]));
}

// E2, test first: a teammate's assignment and comment reach my inbox, and
// read, archive and delete stick.
#[test]
fn a_teammates_changes_reach_my_inbox_and_marks_stick() {
    let mut core = Core::new();
    let t = core.task("ship");
    let me = operator_actor();
    core.as_teammate(
        "human:carol",
        json!({ "type": "set", "id": t, "fields": { "assignee": me } }),
    );
    core.as_teammate(
        "human:carol",
        json!({ "type": "append", "id": t, "kind": "comment", "entry": "over to you" }),
    );
    let inbox = core.inbox(json!({}));
    let mut got = kinds(&inbox);
    got.sort();
    assert_eq!(got, vec!["assigned", "commented"]);
    assert_eq!(inbox["unread"], 2);
    let assigned = inbox["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["kind"] == "assigned")
        .unwrap()["id"]
        .clone();
    let mark = json!({ "project": "demo", "id": assigned });
    core.call("notification.read", mark.clone());
    assert_eq!(core.inbox(json!({}))["unread"], 1);
    assert_eq!(
        kinds(&core.inbox(json!({ "unread": true }))),
        vec!["commented"]
    );
    core.call("notification.archive", mark.clone());
    assert_eq!(kinds(&core.inbox(json!({}))), vec!["commented"]);
    assert_eq!(kinds(&core.inbox(json!({ "archived": true }))).len(), 2);
    core.call("notification.delete", mark.clone());
    assert_eq!(
        kinds(&core.inbox(json!({ "archived": true }))),
        vec!["commented"]
    );
    core.call("notification.readAll", json!({}));
    assert_eq!(core.inbox(json!({}))["unread"], 0);
    let missing = core
        .try_call(
            "notification.read",
            json!({ "project": "demo", "id": "assigned:t-0:1" }),
        )
        .unwrap_err();
    assert_eq!(missing.kind, kernel::rpc::ErrorKind::NotFound);
}

// E4, test first: a reminder becomes a notification at its time.
#[test]
fn a_reminder_lands_in_the_inbox_at_its_time() {
    let core = Core::new();
    let t = core.task("ship");
    let later = kernel::now_ms() + 3_600_000;
    core.call(
        "task.remind",
        json!({ "project": "demo", "id": t, "atMs": later, "note": "chase" }),
    );
    assert_eq!(kinds(&core.inbox(json!({}))), Vec::<String>::new());
    let made = core.call(
        "task.remind",
        json!({ "project": "demo", "id": t, "atMs": 1, "note": "now" }),
    );
    assert_eq!(made["reminders"].as_array().unwrap().len(), 2);
    let inbox = core.inbox(json!({ "kinds": ["reminder"] }));
    assert_eq!(kinds(&inbox), vec!["reminder"]);
    assert_eq!(inbox["notifications"][0]["detail"], "now");
}

// E3, test first: delivery follows settings and happens once.
#[test]
fn delivery_follows_settings_and_happens_once() {
    let mut core = Core::new();
    let t = core.task("ship");
    let me = operator_actor();
    core.as_teammate(
        "human:carol",
        json!({ "type": "set", "id": t, "fields": { "assignee": me } }),
    );
    core.as_teammate(
        "human:carol",
        json!({ "type": "append", "id": t, "kind": "comment", "entry": "hi" }),
    );
    core.call(
        "notification.setSettings",
        json!({ "kind": "commented", "desktop": false }),
    );
    let settings = core.call("notification.settings", json!({}));
    let commented = settings["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["kind"] == "commented")
        .unwrap()
        .clone();
    assert_eq!(
        commented,
        json!({ "kind": "commented", "desktop": false, "phone": false })
    );
    let first = core.call("notification.deliver", json!({}));
    assert_eq!(
        kinds(&json!({ "notifications": first["desktop"] })),
        vec!["assigned"]
    );
    assert_eq!(
        kinds(&json!({ "notifications": first["phone"] })),
        vec!["assigned"]
    );
    let again = core.call("notification.deliver", json!({}));
    assert_eq!(again, json!({ "desktop": [], "phone": [] }));
}

#[test]
fn a_reminder_before_the_epoch_is_refused() {
    let core = Core::new();
    let t = core.task("ship");
    let err = core
        .try_call(
            "task.remind",
            json!({ "project": "demo", "id": t, "atMs": i64::MIN }),
        )
        .unwrap_err();
    assert_eq!(err.kind, kernel::rpc::ErrorKind::InvalidParams);
}
