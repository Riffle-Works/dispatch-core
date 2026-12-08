//! Lane F through the API, in process.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::homes::Homes;

pub(super) struct Core {
    pub kernel: Kernel,
    _dir: tempfile::TempDir,
    folder: tempfile::TempDir,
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

    pub fn try_call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
    }

    pub fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    /// Make a task and answer its id.
    pub fn task(&self, title: &str, body: &str) -> String {
        let made = self.call(
            "task.create",
            json!({ "project": "demo", "title": title, "body": body }),
        );
        made["task"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("{made}"))
            .to_owned()
    }
}

#[test]
fn a_mentioned_task_lists_where_it_was_mentioned() {
    let core = Core::new();
    let target = core.task("target", "");
    let source = core.task("source", &format!("see {target}, cc @wyat"));
    core.call(
        "task.comment",
        json!({ "project": "demo", "id": target, "text": format!("dup of {source}") }),
    );
    let links = core.call(
        "mention.backlinks",
        json!({ "project": "demo", "target": target }),
    );
    assert_eq!(links["backlinks"][0]["task"], source.as_str(), "{links}");
    assert_eq!(links["backlinks"][0]["title"], "source");
    let back = core.call(
        "mention.backlinks",
        json!({ "project": "demo", "target": source }),
    );
    assert_eq!(back["backlinks"][0]["task"], target.as_str(), "{back}");
    assert!(
        back["backlinks"][0]["comment"]
            .as_str()
            .unwrap()
            .starts_with("seq:")
    );
    let person = core.call(
        "mention.backlinks",
        json!({ "project": "demo", "target": "@wyat" }),
    );
    assert_eq!(person["backlinks"][0]["task"], source.as_str());
}

#[test]
fn parsing_says_whether_a_mentioned_person_is_known() {
    let core = Core::new();
    core.call(
        "person.invite",
        json!({ "project": "demo", "handle": "bob" }),
    );
    let parsed = core.call(
        "mention.parse",
        json!({ "project": "demo", "text": "@bob and @eve, not `@code`" }),
    );
    assert_eq!(parsed["mentions"][0]["mention"]["value"], "bob");
    assert_eq!(parsed["mentions"][0]["known"], true);
    assert_eq!(parsed["mentions"][1]["known"], false);
    assert_eq!(parsed["mentions"].as_array().unwrap().len(), 2);
    let bad = core
        .try_call(
            "mention.backlinks",
            json!({ "project": "demo", "target": "nothing" }),
        )
        .unwrap_err();
    assert_eq!(bad.kind, ErrorKind::InvalidParams);
}

// F1: threads through the API, and their comments' mentions.
#[test]
fn a_thread_is_added_replied_edited_resolved_and_listed() {
    let core = Core::new();
    let task = core.task("t", "");
    let other = core.task("other", "");
    let root = core.call(
        "comment.add",
        json!({ "project": "demo", "task": task, "body": "what about this?" }),
    );
    let root_id = root["id"].as_str().unwrap().to_owned();
    assert!(root_id.starts_with("cm-"));
    let reply = core.call(
        "comment.add",
        json!({ "project": "demo", "task": task, "body": format!("see {other}"), "replyTo": root_id }),
    );
    core.call(
        "comment.edit",
        json!({ "project": "demo", "id": root_id, "body": "what about that?" }),
    );
    core.call(
        "comment.resolve",
        json!({ "project": "demo", "id": root_id }),
    );
    let listed = core.call("comment.list", json!({ "project": "demo", "task": task }));
    let thread = &listed["threads"][0];
    assert_eq!(thread["root"]["body"], "what about that?");
    assert_eq!(thread["root"]["edited"], true);
    assert_eq!(thread["root"]["resolved"], true);
    assert_eq!(thread["replies"][0]["id"], reply["id"]);
    let links = core.call(
        "mention.backlinks",
        json!({ "project": "demo", "target": other }),
    );
    assert_eq!(links["backlinks"][0]["comment"], reply["id"], "{links}");
    let gone = core
        .try_call(
            "comment.resolve",
            json!({ "project": "demo", "id": reply["id"] }),
        )
        .unwrap_err();
    assert_eq!(gone.kind, ErrorKind::InvalidParams);
}

// F3: people react to comments and tasks.
#[test]
fn a_reaction_toggles_on_and_off() {
    let core = Core::new();
    let task = core.task("t", "");
    let target = format!("task:{task}");
    let on = core.call(
        "reaction.toggle",
        json!({ "project": "demo", "target": target, "emoji": "👍" }),
    );
    assert_eq!(on["reactions"]["👍"].as_array().unwrap().len(), 1);
    let listed = core.call(
        "reaction.list",
        json!({ "project": "demo", "target": target }),
    );
    assert_eq!(listed["reactions"], on["reactions"]);
    let off = core.call(
        "reaction.toggle",
        json!({ "project": "demo", "target": target, "emoji": "👍" }),
    );
    assert_eq!(off["reactions"], json!({}));
}
