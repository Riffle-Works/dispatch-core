//! The session page's methods through the API, in process: an agent's own
//! calls, and its person's.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

struct Core {
    kernel: Kernel,
    folder: tempfile::TempDir,
}

const PERSON: Caller = Caller {
    transport: Transport::InProcess,
    tier: kernel::methods::Tier::Operator,
};

impl Core {
    fn new() -> Arc<Core> {
        let info = kernel::CoreInfo {
            name: "test".into(),
            version: "0".into(),
            session: "test".into(),
        };
        let kernel =
            Kernel::in_memory(info, crate::methods::table(), EventConfig::default()).unwrap();
        Arc::new(Core {
            kernel,
            folder: tempfile::tempdir().unwrap(),
        })
    }

    fn call(&self, who: Caller, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel.call(who, method, params)
    }

    fn session(&self, key: &str) -> (String, Caller) {
        let joined = self
            .call(
                PERSON,
                "session.join",
                json!({ "client": "claude-code", "key": key, "cwd": self.folder.path() }),
            )
            .unwrap();
        let id = joined["session"]["id"].as_str().unwrap().to_owned();
        let n: i64 = self
            .kernel
            .read(|c| Ok(c.query_row("SELECT n FROM sessions WHERE id = ?1", [&id], |r| r.get(0))?))
            .unwrap();
        (id, Caller::session(Transport::InProcess, n))
    }
}

#[test]
fn an_agents_task_list_reaches_its_person_and_is_replaced_whole() {
    let core = Core::new();
    let (id, agent) = core.session("a");
    let mut sub = core.kernel.subscribe().unwrap();
    core.call(
        agent,
        "session.setPlan",
        json!({ "steps": [
            { "text": " Read it ", "state": "active" }, { "text": "Fix it", "state": "pending" }] }),
    )
    .unwrap();
    let event = sub.rx.try_recv().unwrap();
    assert_eq!(event.kind, "session.planChanged");
    assert_eq!(event.data["session"], id.as_str());
    let plan = core
        .call(PERSON, "session.plan", json!({ "session": id }))
        .unwrap();
    assert_eq!(plan["steps"][0]["text"], "Read it");

    core.call(agent, "session.setPlan", json!({ "steps": [] }))
        .unwrap();
    let plan = core
        .call(PERSON, "session.plan", json!({ "session": id }))
        .unwrap();
    assert_eq!(plan["steps"], json!([]));

    for bad in ["", "two\nlines"] {
        let steps = json!({ "steps": [{ "text": bad, "state": "done" }] });
        assert!(core.call(agent, "session.setPlan", steps).is_err());
    }
    assert!(
        core.call(PERSON, "session.setPlan", json!({ "steps": [] }))
            .is_err(),
        "only an agent has a task list"
    );
}

#[test]
fn a_shared_file_is_listed_for_its_person_and_said_gone_once_it_is() {
    let core = Core::new();
    let (id, agent) = core.session("a");
    let path = core.folder.path().join("report.md");
    std::fs::write(&path, "hi").unwrap();
    core.call(
        agent,
        "session.shareFile",
        json!({ "path": path, "note": "The report" }),
    )
    .unwrap();
    let files = || {
        core.call(PERSON, "session.files", json!({ "session": id }))
            .unwrap()["files"]
            .clone()
    };
    assert_eq!(files()[0]["name"], "report.md");
    assert_eq!(files()[0]["note"], "The report");
    assert_eq!(files()[0]["exists"], true);
    // Shared again, it is still one file.
    core.call(agent, "session.shareFile", json!({ "path": path }))
        .unwrap();
    assert_eq!(files().as_array().unwrap().len(), 1);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(files()[0]["exists"], false);

    for bad in [json!("report.md"), json!(path), json!(core.folder.path())] {
        assert!(
            core.call(agent, "session.shareFile", json!({ "path": bad }))
                .is_err(),
            "{bad}: relative, gone or a folder"
        );
    }
}

/// The next browser ask, as the app hears it.
fn asked(events: &mut kernel::events::Subscription) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        match events.rx.try_recv() {
            Ok(e) if e.kind == "browser.asked" => {
                assert!(
                    !Value::Object(e.data.clone())
                        .to_string()
                        .contains("hunter2"),
                    "what is typed stays out of the event log"
                );
                return e.data["ask"].as_str().unwrap().to_owned();
            }
            _ => assert!(std::time::Instant::now() < deadline, "no ask came"),
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn an_agents_browser_act_is_held_until_the_app_answers_it() {
    let core = Core::new();
    let (id, agent) = core.session("a");
    let mut sub = core.kernel.subscribe().unwrap();
    let act = |params: Value| {
        let core = core.clone();
        std::thread::spawn(move || core.call(agent, "browser.act", params))
    };

    let held = act(json!({ "action": "type", "ref": "e3", "text": "hunter2", "submit": true }));
    let ask = asked(&mut sub);
    let taken = core
        .call(PERSON, "browser.take", json!({ "ask": ask }))
        .unwrap();
    assert_eq!(taken["session"], id.as_str());
    assert_eq!(taken["act"]["text"], "hunter2");
    assert_eq!(taken["act"]["ref"], "e3");
    let again = core.call(PERSON, "browser.take", json!({ "ask": ask }));
    assert_eq!(again.unwrap_err().kind, ErrorKind::Conflict);
    let page = json!({ "url": "https://x.test/", "title": "X" });
    core.call(
        PERSON,
        "browser.answer",
        json!({ "ask": ask, "page": page }),
    )
    .unwrap();
    assert_eq!(held.join().unwrap().unwrap(), page);

    let held = act(json!({ "action": "read" }));
    let ask = asked(&mut sub);
    core.call(PERSON, "browser.take", json!({ "ask": ask }))
        .unwrap();
    core.call(
        PERSON,
        "browser.answer",
        json!({ "ask": ask, "error": "no page is open" }),
    )
    .unwrap();
    assert_eq!(held.join().unwrap().unwrap_err().message, "no page is open");

    // Nobody waits any more.
    let late = core
        .call(
            PERSON,
            "browser.answer",
            json!({ "ask": ask, "error": "x" }),
        )
        .unwrap();
    assert_eq!(late["waiting"], false);
}

#[test]
fn a_browser_act_is_refused_when_malformed_or_with_no_app_and_only_the_app_answers() {
    let core = Core::new();
    let (_, agent) = core.session("a");
    for bad in [
        json!({ "action": "open" }),
        json!({ "action": "open", "url": "file:///etc/passwd" }),
        json!({ "action": "open", "url": "javascript:alert(1)" }),
        json!({ "action": "click" }),
        json!({ "action": "type", "ref": "e1" }),
    ] {
        let e = core.call(agent, "browser.act", bad.clone()).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidParams, "{bad}");
    }
    for method in ["browser.take", "browser.answer", "session.pullAutoMerge"] {
        let e = core
            .call(agent, method, json!({ "ask": "b-1" }))
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Forbidden, "{method}");
    }
    let e = core
        .call(agent, "browser.act", json!({ "action": "read" }))
        .unwrap_err();
    assert!(e.message.contains("app is not open"), "{}", e.message);
}

#[test]
fn a_session_outside_git_has_no_branch_and_no_pull_request() {
    let core = Core::new();
    let (id, _) = core.session("a");
    let now = core
        .call(PERSON, "session.pull", json!({ "session": id }))
        .unwrap();
    assert_eq!(now, json!({}));
}

#[test]
fn a_runs_agent_reaches_neither_its_persons_browser_nor_their_chats() {
    let core = Core::new();
    let (id, agent) = core.session("a");
    core.kernel
        .write(|w| {
            w.conn().execute(
                "INSERT INTO run_sessions (session, run, phase) VALUES (?1, 'r-1', 'work')",
                [&id],
            )?;
            Ok(())
        })
        .unwrap();
    for (method, params) in [
        ("browser.act", json!({ "action": "read" })),
        ("chat.search", json!({ "query": "x" })),
        ("chat.read", json!({ "chat": "x" })),
    ] {
        let e = core.call(agent, method, params).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Forbidden, "{method}");
    }
}
