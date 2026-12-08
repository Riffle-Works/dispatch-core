//! `task.query` through the API, in process: words and trees, `me`,
//! groups with counts, CSV, every project at once, and a bad filter refused.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use crate::homes::Homes;

pub struct Core {
    pub kernel: Kernel,
    /// The same boards the table's methods use, for writes no method makes.
    pub board: crate::methods::task::board::Board,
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
            crate::methods::table_with(homes.clone()),
            EventConfig::default(),
        )
        .unwrap();
        let board = crate::methods::task::board::Board {
            homes,
            links: crate::links::Links::new(&dir.path().join("links")),
            sessions: sessions::Sessions::new("me".into(), sessions::STALL_AFTER),
        };
        let mut core = Core {
            kernel,
            board,
            _dir: dir,
            folders: Vec::new(),
        };
        core.project("demo");
        core
    }

    pub fn project(&mut self, name: &str) {
        let folder = tempfile::tempdir().unwrap();
        self.call(
            "project.add",
            json!({ "path": folder.path(), "name": name }),
        );
        self.folders.push(folder);
    }

    pub fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {}", e.message))
    }

    /// A `Ctx` for calling module functions directly, as the operator.
    pub fn ctx(&self) -> kernel::methods::Ctx<'_> {
        kernel::methods::Ctx {
            caller: Caller::new(Transport::InProcess),
            kernel: &self.kernel,
            stream: None,
        }
    }

    pub fn try_call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.kernel
            .call(Caller::new(Transport::InProcess), method, params)
    }

    pub fn task(&self, project: &str, id: &str, fields: &Value) {
        let mut params = json!({ "project": project, "id": id, "title": id, "fields": fields });
        if let Some(title) = fields.get("title") {
            params["title"] = title.clone();
        }
        self.call("task.create", params);
    }

    /// The ids `params` finds, in order.
    pub fn ids(&self, params: Value) -> Vec<String> {
        self.call("task.query", params)["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn me() -> String {
    format!(
        "human:{}",
        std::env::var("USER").unwrap_or_else(|_| "operator".into())
    )
}

fn seeded() -> Core {
    let core = Core::new();
    core.task(
        "demo",
        "t-a",
        &json!({ "title": "Fix login", "priority": "urgent", "assignee": me(),
                "labels": ["bug"], "status": "working" }),
    );
    core.task(
        "demo",
        "t-b",
        &json!({ "title": "Write docs", "priority": "low", "blockedBy": ["t-a"] }),
    );
    core.task(
        "demo",
        "t-c",
        &json!({ "title": "Old work", "status": "landed", "priority": "high" }),
    );
    core.call(
        "task.comment",
        json!({ "project": "demo", "id": "t-b", "text": "mention the login retry" }),
    );
    core
}

#[test]
fn words_and_trees_find_the_same_tasks_and_me_is_the_caller() {
    let core = seeded();
    let q = |q: &str| core.ids(json!({ "project": "demo", "q": q }));
    assert_eq!(q("assignee:me"), ["t-a"]);
    assert_eq!(q("is:blocked"), ["t-b"]);
    assert_eq!(q("retry"), ["t-b"]);
    let tree = core.ids(json!({
        "project": "demo",
        "filter": { "field": "assignee", "op": "is", "value": "me" },
    }));
    assert_eq!(tree, ["t-a"]);
}

#[test]
fn groups_come_with_counts_and_rows_into_tasks() {
    let core = seeded();
    let answer = core.call(
        "task.query",
        json!({ "project": "demo", "group": "statusType", "sort": [{ "field": "priority" }],
                "limit": 2 }),
    );
    assert_eq!(answer["total"], 3);
    assert_eq!(answer["tasks"].as_array().unwrap().len(), 2);
    let groups: Vec<(String, u64)> = answer["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            (
                g["key"].as_str().unwrap().to_owned(),
                g["count"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        [("backlog", 1), ("started", 1), ("completed", 1)].map(|(k, n)| (k.to_owned(), n))
    );
    // t-a (urgent) and t-c (high) are shown; t-b is counted, not listed.
    assert_eq!(answer["groups"][0]["rows"], json!([]));
    assert_eq!(
        answer["tasks"][usize::try_from(answer["groups"][1]["rows"][0].as_u64().unwrap()).unwrap()]
            ["id"],
        "t-a"
    );
}

#[test]
fn csv_is_added_on_request() {
    let core = seeded();
    let answer = core.call(
        "task.query",
        json!({ "project": "demo", "q": "priority:urgent", "format": "csv",
                "columns": ["id", "title", "labels"] }),
    );
    assert_eq!(answer["csv"], "id,title,labels\r\nt-a,Fix login,bug\r\n");
    let plain = core.call("task.query", json!({ "project": "demo" }));
    assert!(plain.get("csv").is_none());
}

#[test]
fn everywhere_reads_every_project() {
    let mut core = seeded();
    core.project("other");
    core.task(
        "other",
        "t-x",
        &json!({ "title": "Elsewhere", "priority": "urgent" }),
    );
    let here = core.ids(json!({ "project": "demo", "q": "priority:urgent" }));
    assert_eq!(here, ["t-a"]);
    let all = core.call(
        "task.query",
        json!({ "project": "demo", "everywhere": true, "q": "priority:urgent" }),
    );
    let mut found: Vec<(String, String)> = all["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["id"].as_str().unwrap().into(),
                t["project"].as_str().unwrap().into(),
            )
        })
        .collect();
    found.sort();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].0, "t-a");
    assert_eq!(found[1].0, "t-x");
    assert_ne!(found[0].1, found[1].1);
    assert_eq!(core.ids(json!({ "q": "priority:urgent" })).len(), 2);
}

#[test]
fn a_bad_filter_is_refused_as_invalid_params() {
    let core = seeded();
    let err = core
        .try_call(
            "task.query",
            json!({ "project": "demo", "q": "colour:red" }),
        )
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidParams);
    assert!(err.message.contains("colour"), "{}", err.message);
}
