//! Follow-ups through the API, in process: the person, agent sessions, the
//! final-message capture, promotion and the run sweep.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::homes::Homes;

struct Core {
    kernel: Kernel,
    folder: tempfile::TempDir,
    _dir: tempfile::TempDir,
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
        kernel
            .call(
                Caller::new(Transport::InProcess),
                "project.add",
                json!({ "path": folder.path(), "name": "demo" }),
            )
            .unwrap();
        Core {
            kernel,
            folder,
            _dir: dir,
        }
    }

    fn try_as(&self, caller: Caller, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel.call(caller, method, params)
    }

    fn call(&self, method: &str, params: Value) -> Value {
        self.try_as(Caller::new(Transport::InProcess), method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    /// A joined agent session: its id and the caller it calls as.
    fn session(&self, key: &str) -> (String, Caller) {
        let joined = self.call(
            "session.join",
            json!({ "client": "claude-code", "key": key, "cwd": self.folder.path() }),
        );
        let id = joined["session"]["id"].as_str().unwrap().to_owned();
        let n: i64 = self
            .kernel
            .read(|c| Ok(c.query_row("SELECT n FROM sessions WHERE id = ?1", [&id], |r| r.get(0))?))
            .unwrap();
        (id, Caller::session(Transport::InProcess, n))
    }

    fn sql(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) {
        self.kernel
            .write(|w| {
                w.conn().execute(sql, params)?;
                Ok(())
            })
            .unwrap();
    }

    fn titles(&self, params: Value) -> Vec<String> {
        self.call("followup.list", params)["followups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["title"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn the_person_files_snoozes_and_finishes_a_followup() {
    let core = Core::new();
    let mut sub = core.kernel.subscribe().unwrap();
    let f = core.call("followup.add", json!({ "title": "  Call the bank  " }));
    let event = sub.rx.try_recv().unwrap();
    assert_eq!(event.kind, "followup.changed");
    assert_eq!(event.data["followup"]["title"], "Call the bank");
    assert_eq!(f["title"], "Call the bank");
    assert_eq!(f["origin"], "person");
    assert_eq!(f["state"], "open");
    let id = f["id"].as_str().unwrap();
    let list = core.call("followup.list", json!({}));
    assert_eq!(list["open"], 1);
    let snap = core.kernel.subscribe().unwrap().snapshot;
    assert_eq!(snap["followups"][0]["id"], id);

    let later = kernel::now_ms() + 60_000;
    let snoozed = core.call(
        "followup.set",
        json!({ "id": id, "state": "snoozed", "snoozedUntilMs": later }),
    );
    assert_eq!(snoozed["snoozedUntilMs"], later);
    assert_eq!(core.call("followup.list", json!({}))["open"], 0);
    assert_eq!(
        core.titles(json!({ "states": ["open"] })),
        Vec::<String>::new()
    );

    let done = core.call("followup.done", json!({ "id": id }));
    assert_eq!(done["state"], "done");
    assert!(done.get("snoozedUntilMs").is_none());
    assert_eq!(core.titles(json!({})), Vec::<String>::new());
    assert_eq!(core.titles(json!({ "all": true })), ["Call the bank"]);
    let snap = core.kernel.subscribe().unwrap().snapshot;
    assert_eq!(snap["followups"], json!([]), "done ones leave the snapshot");

    let bad = core
        .try_as(
            Caller::new(Transport::InProcess),
            "followup.set",
            json!({ "id": id, "state": "snoozed" }),
        )
        .unwrap_err();
    assert_eq!(bad.kind, ErrorKind::InvalidParams);
}

#[test]
fn a_session_reaches_only_the_followups_it_filed() {
    let core = Core::new();
    let (a, as_a) = core.session("k-a");
    let (_, as_b) = core.session("k-b");
    let mine = core
        .try_as(as_a, "followup.add", json!({ "title": "Write the test" }))
        .unwrap();
    assert_eq!(mine["session"], a.as_str());
    assert_eq!(mine["origin"], "agent");
    assert_eq!(mine["createdBy"], format!("session:{a}"));
    let id = mine["id"].as_str().unwrap();

    let refused = core
        .try_as(as_b, "followup.done", json!({ "id": id }))
        .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Forbidden);
    let listed = core.try_as(as_b, "followup.list", json!({})).unwrap();
    assert_eq!(listed["followups"], json!([]));
    let elsewhere = core
        .try_as(as_b, "followup.add", json!({ "title": "x", "session": a }))
        .unwrap_err();
    assert_eq!(elsewhere.kind, ErrorKind::Forbidden);

    core.try_as(as_a, "followup.done", json!({ "id": id }))
        .unwrap();
    // The person sees every session's, and can ask for one session's.
    assert_eq!(
        core.titles(json!({ "session": a, "all": true })),
        ["Write the test"]
    );
    let promote = core
        .try_as(
            as_a,
            "followup.promote",
            json!({ "id": id, "project": "demo" }),
        )
        .unwrap_err();
    assert_eq!(promote.kind, ErrorKind::Forbidden);
}

#[test]
fn a_final_message_is_captured_once_per_session() {
    let core = Core::new();
    let (a, as_a) = core.session("k-a");
    let text = "Shipped.\n\n## For you\n- Rotate the key\n- Renew the domain\n";
    let first = core
        .try_as(as_a, "followup.capture", json!({ "text": text }))
        .unwrap();
    assert_eq!(first["found"], 2);
    assert_eq!(first["added"].as_array().unwrap().len(), 2);
    assert_eq!(first["added"][0]["origin"], "captured");

    // The same list again, from the hook as the person, adds only the new.
    let again = core.call(
        "followup.capture",
        json!({ "session": a, "text": format!("{text}- Tell Wyat\n") }),
    );
    assert_eq!(again["found"], 3);
    assert_eq!(again["added"][0]["title"], "Tell Wyat");
    // A session's own captured items are its to finish.
    let id = first["added"][0]["id"].as_str().unwrap();
    core.try_as(as_a, "followup.done", json!({ "id": id }))
        .unwrap();
    let none = core.call("followup.capture", json!({ "session": a, "text": text }));
    assert_eq!(none["added"], json!([]));
    let unnamed = core
        .try_as(
            Caller::new(Transport::InProcess),
            "followup.capture",
            json!({ "text": text }),
        )
        .unwrap_err();
    assert_eq!(unnamed.kind, ErrorKind::InvalidParams);
}

#[test]
fn promoting_makes_a_task_and_finishes_the_followup() {
    let core = Core::new();
    let (a, _) = core.session("k-a");
    let f = core.call(
        "followup.add",
        json!({ "title": "Port the graph", "body": "elkjs", "session": a }),
    );
    let id = f["id"].as_str().unwrap();
    let out = core.call(
        "followup.promote",
        json!({ "id": id, "project": "demo", "priority": "high" }),
    );
    let task = out["task"]["id"].as_str().unwrap();
    assert_eq!(out["followup"]["state"], "done");
    assert_eq!(out["followup"]["task"], task);
    let got = core.call("task.get", json!({ "project": "demo", "id": task }));
    assert!(got.to_string().contains("Port the graph"), "{got}");
    assert!(
        got.to_string().contains(&format!("from session `{a}`")),
        "{got}"
    );
    let twice = core
        .try_as(
            Caller::new(Transport::InProcess),
            "followup.promote",
            json!({ "id": id, "project": "demo" }),
        )
        .unwrap_err();
    assert_eq!(twice.kind, ErrorKind::Conflict);
}

#[test]
fn the_sweep_captures_runs_final_messages_after_its_first_pass() {
    let core = Core::new();
    let (s, _) = core.session("k-run");
    core.sql(
        "INSERT INTO run_sessions (session, run, phase) VALUES (?1, 'r-1', 'work')",
        &[&s],
    );
    let entry = |n: i64, kind: &str, phase: &str, text: &str| {
        let data = json!({ "n": n, "kind": kind, "phase": phase, "text": text }).to_string();
        core.sql(
            "INSERT INTO run_entries (run, n, at_ms, data) VALUES ('r-1', ?1, 0, ?2)",
            &[&n, &data],
        );
    };
    entry(
        1,
        "result",
        "work",
        "## For you\n- Read what came before followups",
    );
    super::scan::sweep(&core.kernel).unwrap();
    assert_eq!(core.titles(json!({})), Vec::<String>::new());

    entry(
        2,
        "result",
        "review",
        "## For you\n- Read a reviewer's note",
    );
    entry(
        3,
        "assistant",
        "work",
        "## For you\n- Read mid-turn chatter",
    );
    entry(
        4,
        "result",
        "work",
        "## Left to do\n- Run lint\n\n## For you\n- Rotate the key",
    );
    super::scan::sweep(&core.kernel).unwrap();
    super::scan::sweep(&core.kernel).unwrap();
    let list = core.call("followup.list", json!({ "run": "r-1" }));
    let f = &list["followups"];
    assert_eq!(f.as_array().unwrap().len(), 1, "{list}");
    assert_eq!(f[0]["title"], "Rotate the key");
    assert_eq!(f[0]["session"], s.as_str());
}

#[test]
fn a_promotion_retried_after_the_task_was_made_makes_no_second_task() {
    let core = Core::new();
    let f = core.call("followup.add", json!({ "title": "Ship the fix" }));
    let id = f["id"].as_str().unwrap();
    // The first attempt made the task, then failed before tying the
    // follow-up: replay its `task.create` exactly.
    let (task_id, cid) = super::api::promotion_ids(id);
    core.call(
        "task.create",
        json!({ "project": "demo", "title": "Ship the fix", "id": task_id, "cid": cid }),
    );
    let out = core.call("followup.promote", json!({ "id": id, "project": "demo" }));
    assert_eq!(out["task"]["id"], task_id.as_str());
    assert_eq!(out["followup"]["task"], task_id.as_str());
    assert_eq!(out["followup"]["state"], "done");
    let tasks = core.call("task.list", json!({ "project": "demo" }));
    assert_eq!(tasks["tasks"].as_array().unwrap().len(), 1, "{tasks:#}");
}

#[test]
fn removing_a_project_drops_its_open_followups() {
    let core = Core::new();
    let project = core.call("project.list", json!({}))["projects"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let by_id = core.call("followup.add", json!({ "title": "a", "project": project }));
    let by_name = core.call("followup.add", json!({ "title": "b", "project": "demo" }));
    let finished = core.call("followup.add", json!({ "title": "c", "project": "demo" }));
    core.call("followup.done", json!({ "id": finished["id"] }));
    let elsewhere = core.call("followup.add", json!({ "title": "d", "project": "other" }));
    let loose = core.call("followup.add", json!({ "title": "e" }));

    core.call("project.remove", json!({ "project": "demo" }));

    let all = core.call("followup.list", json!({ "all": true }));
    let state = |f: &Value| {
        all["followups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == f["id"])
            .unwrap()["state"]
            .clone()
    };
    assert_eq!(state(&by_id), "dropped");
    assert_eq!(state(&by_name), "dropped");
    assert_eq!(state(&finished), "done");
    assert_eq!(state(&elsewhere), "open");
    assert_eq!(state(&loose), "open");
}
