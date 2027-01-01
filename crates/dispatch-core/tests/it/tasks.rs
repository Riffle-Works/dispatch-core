//! Phase 2: the board through the API, end to end.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use terminals::platform::Stream;

use serde_json::{Value, json};

use crate::common::Session;

/// A project folder registered with the session's core.
fn project(session: &Session, name: &str) -> tempfile::TempDir {
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let path = folder.path().to_str().unwrap().to_owned();
    session.run_json(&["project", "add", &path, "--name", name]);
    folder
}

fn in_folder(session: &Session, folder: &Path, args: &[&str]) -> Value {
    let mut args = args.to_vec();
    args.push("--json");
    let out = session
        .command()
        .current_dir(folder)
        .args(&args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn two_projects_tasks_never_appear_in_each_others_lists() {
    let session = Session::new();
    let (a, b) = (project(&session, "a"), project(&session, "b"));
    in_folder(&session, a.path(), &["task", "create", "only in a"]);
    in_folder(&session, b.path(), &["task", "create", "only in b"]);
    let titles = |folder: &Path| -> Vec<String> {
        in_folder(&session, folder, &["task", "list"])["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["fields"]["title"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(titles(a.path()), ["only in a"]);
    assert_eq!(titles(b.path()), ["only in b"]);
}

#[test]
fn the_cli_creates_edits_lists_and_removes_a_task() {
    let session = Session::new();
    let folder = project(&session, "scratch");
    let f = folder.path();
    let created = in_folder(
        &session,
        f,
        &[
            "task",
            "create",
            "Write it",
            "--priority",
            "high",
            "--labels",
            "core",
        ],
    );
    let id = created["task"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["task"]["fields"]["status"], "draft");

    let rev = created["task"]["revs"]["status"].as_u64().unwrap();
    let base = json!({ "status": rev }).to_string();
    let set = in_folder(
        &session,
        f,
        &["task", "set", &id, "--status", "ready", "--base", &base],
    );
    assert_eq!(set["task"]["fields"]["status"], "ready");

    // A second edit against the old rev is stale and told what won.
    let out = session
        .command()
        .current_dir(f)
        .args(["task", "set", &id, "--status", "working", "--base", &base])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(73), "conflict");
    assert!(String::from_utf8_lossy(&out.stderr).contains("status = \\\"ready\\\""));

    in_folder(&session, f, &["task", "comment", &id, "first look"]);
    let got = in_folder(&session, f, &["task", "get", &id]);
    assert_eq!(got["records"][0]["entry"], "first look");
    assert_eq!(
        in_folder(&session, f, &["task", "list", "--label", "core"])["tasks"][0]["id"],
        id
    );
    assert_eq!(
        in_folder(&session, f, &["task", "next"])["tasks"][0]["id"],
        id
    );

    in_folder(&session, f, &["task", "remove", &id]);
    assert_eq!(
        in_folder(&session, f, &["task", "list", "--all"])["tasks"],
        json!([])
    );
}

#[test]
fn a_status_the_project_does_not_define_is_refused_with_the_valid_ones() {
    let session = Session::new();
    let folder = project(&session, "custom");
    std::fs::create_dir(folder.path().join(".dispatch")).unwrap();
    std::fs::write(
        folder.path().join(".dispatch/config.yml"),
        "statuses:\n  - name: Todo\n    type: unstarted\n  - name: Done\n    type: completed\n",
    )
    .unwrap();
    let out = session
        .command()
        .current_dir(folder.path())
        .args(["task", "create", "x", "--status", "someday"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(64));
    assert!(String::from_utf8_lossy(&out.stderr).contains("use one of: Todo, Done"));
    let ok = in_folder(
        &session,
        folder.path(),
        &["task", "create", "y", "--status", "Todo"],
    );
    assert_eq!(ok["task"]["fields"]["status"], "Todo");
    // A built-in word resolves through the role its status plays here.
    let ready = in_folder(
        &session,
        folder.path(),
        &["task", "create", "z", "--status", "ready"],
    );
    assert_eq!(ready["task"]["fields"]["status"], "Todo");
}

/// A client that keeps a board from `events.subscribe` by applying events.
fn read(reader: &mut BufReader<Stream>) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn apply(board: &mut BTreeMap<String, Value>, claims: &mut BTreeMap<String, Value>, e: &Value) {
    let key = format!(
        "{}/{}",
        e["project"].as_str().unwrap_or(""),
        e["id"].as_str().or(e["task"].as_str()).unwrap_or("")
    );
    match e["type"].as_str().unwrap() {
        "task.created" | "task.changed" => {
            let task = board
                .entry(key)
                .or_insert_with(|| json!({ "fields": {}, "records": [] }));
            for (k, v) in e["fields"].as_object().unwrap() {
                task["fields"][k] = v.clone();
            }
        }
        "task.appended" => board.get_mut(&key).unwrap()["records"]
            .as_array_mut()
            .unwrap()
            .push(e["record"].clone()),
        "task.removed" => {
            board.remove(&key);
        }
        "claim.granted" => {
            let claim = &e["claim"];
            claims.insert(
                format!(
                    "{}/{}",
                    e["project"].as_str().unwrap(),
                    claim["task"].as_str().unwrap()
                ),
                claim["holder"].clone(),
            );
        }
        "claim.released" => {
            claims.remove(&key);
        }
        _ => {}
    }
}

#[test]
fn a_subscriber_that_only_applies_events_ends_with_the_fresh_snapshots_board() {
    let session = Session::new();
    let folder = project(&session, "board");
    let f = folder.path();
    let (mut reader, mut writer) = session.operator_socket();
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe"}}"#
    )
    .unwrap();
    let start = read(&mut reader)["result"].clone();
    assert_eq!(start["tasks"], json!([]));

    let a = in_folder(
        &session,
        f,
        &["task", "create", "a", "--writes", "src/a/**"],
    )["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let b = in_folder(&session, f, &["task", "create", "b"])["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    in_folder(&session, f, &["task", "set", &a, "--status", "ready"]);
    in_folder(&session, f, &["task", "comment", &b, "hello"]);
    in_folder(
        &session,
        f,
        &[
            "task", "claim", &a, "--holder", "s1", "--writes", "src/a/**",
        ],
    );
    in_folder(&session, f, &["task", "remove", &b]);
    let seq = in_folder(&session, f, &["core", "status"])["seq"]
        .as_u64()
        .unwrap();

    let (mut board, mut claims) = (BTreeMap::new(), BTreeMap::new());
    loop {
        let msg = read(&mut reader);
        if msg["method"] == "event" {
            apply(&mut board, &mut claims, &msg["params"]);
            if msg["params"]["seq"].as_u64() == Some(seq) {
                break;
            }
        }
    }
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":2,"method":"events.subscribe"}}"#
    )
    .unwrap();
    let fresh = loop {
        let msg = read(&mut reader);
        if msg["id"] == 2 {
            break msg["result"].clone();
        }
    };
    let snapshot: BTreeMap<String, Value> = fresh["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                format!(
                    "{}/{}",
                    t["project"].as_str().unwrap(),
                    t["id"].as_str().unwrap()
                ),
                json!({ "fields": t["fields"], "records": t["records"] }),
            )
        })
        .collect();
    assert_eq!(board, snapshot);
    let snapshot_claims: BTreeMap<String, Value> = fresh["claims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                format!(
                    "{}/{}",
                    c["project"].as_str().unwrap(),
                    c["task"].as_str().unwrap()
                ),
                c["holder"].clone(),
            )
        })
        .collect();
    assert_eq!(claims, snapshot_claims);
    assert_eq!(claims.len(), 1);
}

/// Today's SQLite backend, cut down to the columns the import reads.
fn old_sqlite_board(folder: &Path) {
    let dot = folder.join(".dispatch");
    std::fs::create_dir_all(&dot).unwrap();
    std::fs::write(dot.join("storage.json"), r#"{"backend":"sqlite"}"#).unwrap();
    let conn = rusqlite::Connection::open(dot.join("dispatch.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL, kind TEXT NOT NULL,
           parent TEXT, milestone TEXT, blocked_by TEXT NOT NULL, labels TEXT NOT NULL, priority TEXT NOT NULL,
           assignee TEXT NOT NULL, created TEXT NOT NULL, updated TEXT NOT NULL, external TEXT,
           self_review INTEGER NOT NULL, fix_loop INTEGER, writes TEXT NOT NULL, risk TEXT NOT NULL, model TEXT,
           archived_at TEXT, exercised INTEGER NOT NULL, derived_from TEXT, slug TEXT NOT NULL, body TEXT NOT NULL);
         CREATE TABLE comments (id TEXT PRIMARY KEY, task_id TEXT NOT NULL, author TEXT NOT NULL, body TEXT NOT NULL,
           created TEXT NOT NULL, updated TEXT NOT NULL, parent_id TEXT, external TEXT);
         CREATE TABLE ledger_entries (id TEXT PRIMARY KEY, milestone_id TEXT, source_task_id TEXT, kind TEXT NOT NULL,
           title TEXT NOT NULL, detail TEXT NOT NULL, applies_to TEXT NOT NULL, created_at TEXT NOT NULL, authored_by TEXT NOT NULL);
         INSERT INTO tasks VALUES ('e-1','Milestone','todo','epic',NULL,NULL,'[]','[]','high','none',
           '2026-01-01T00:00:00.000Z','2026-01-02T00:00:00.000Z',NULL,0,NULL,'[]','routine',NULL,NULL,0,NULL,'m','');
         INSERT INTO tasks VALUES ('t-1','Child','done','task','e-1',NULL,'[\"e-1\"]','[\"x\"]','low','agent',
           '2026-01-03T00:00:00.000Z','2026-01-04T00:00:00.000Z',NULL,1,0,'[\"src/**\"]','elevated','opus',NULL,1,NULL,'c','Body');
         INSERT INTO comments VALUES ('k-1','t-1','human:w','nice','2026-01-05T00:00:00Z','2026-01-05T00:00:00Z',NULL,NULL);
         INSERT INTO ledger_entries VALUES ('l-1','e-1',NULL,'lesson','T','D','all','2026-01-06T00:00:00Z','agent');
         INSERT INTO ledger_entries VALUES ('l-2',NULL,NULL,'lesson','orphan','D','all','2026-01-06T00:00:00Z','agent');",
    )
    .unwrap();
}

#[test]
fn import_copies_an_old_sqlite_board_once() {
    let session = Session::new();
    let folder = project(&session, "old");
    old_sqlite_board(folder.path());
    let f = folder.path();
    let first = in_folder(&session, f, &["project", "import"]);
    assert_eq!(
        first,
        json!({ "source": "sqlite", "tasks": 2, "comments": 1, "findings": 0, "ledger": 1, "skipped": 1 })
    );
    assert_eq!(
        in_folder(&session, f, &["project", "import"]),
        first,
        "a second import changes nothing"
    );
    let child = in_folder(&session, f, &["task", "get", "t-1"]);
    let fields = &child["fields"];
    assert_eq!(
        fields["status"], "landed",
        "old status names become today's"
    );
    assert_eq!(
        fields["created"], "2026-01-03T00:00:00.000Z",
        "history is kept"
    );
    assert_eq!(fields["blockedBy"], json!(["e-1"]));
    assert_eq!(
        (fields["selfReview"].clone(), fields["fixLoop"].clone()),
        (json!(true), json!(false))
    );
    assert_eq!(child["records"][0]["entry"]["body"], "nice");
    let milestone = in_folder(&session, f, &["task", "get", "e-1"]);
    assert_eq!(milestone["fields"]["kind"], "milestone");
    assert_eq!(milestone["records"][0]["kind"], "ledger");
    assert_eq!(
        in_folder(&session, f, &["task", "list", "--all"])["tasks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn import_reads_task_files_too() {
    let session = Session::new();
    let folder = project(&session, "files");
    let tasks = folder.path().join(".dispatch/tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(
        tasks.join("t-0022cd-call.md"),
        "---\nid: t-0022cd\ntitle: Call\nstatus: ready\nkind: task\nparent: null\nmilestone: null\nblocked-by: []\nlabels: []\npriority: none\nassignee: none\ncreated: 2026-09-13T05:49:34.003Z\nupdated: 2026-09-13T05:49:34.003Z\nexternal: linear:28de\nwrites: []\n---\n\n## Description\n\nHi.\n",
    )
    .unwrap();
    let out = in_folder(&session, folder.path(), &["project", "import"]);
    assert_eq!(
        (out["source"].clone(), out["tasks"].clone()),
        (json!("files"), json!(1))
    );
    let task = in_folder(&session, folder.path(), &["task", "get", "t-0022cd"]);
    assert_eq!(task["fields"]["external"], "linear:28de");
    assert_eq!(task["fields"]["body"], "## Description\n\nHi.\n");
}

#[test]
fn overlapping_claims_are_both_granted_and_the_overlap_stays_visible() {
    let session = Session::new();
    let folder = project(&session, "overlap");
    let f = folder.path();
    let mut ids = Vec::new();
    for title in ["a", "b"] {
        let task = in_folder(
            &session,
            f,
            &["task", "create", title, "--writes", "src/team/**"],
        );
        ids.push(task["task"]["id"].as_str().unwrap().to_owned());
    }
    let first = in_folder(
        &session,
        f,
        &[
            "task",
            "claim",
            &ids[0],
            "--holder",
            "s1",
            "--writes",
            "src/team/**",
        ],
    );
    assert_eq!(first["overlaps"], json!([]));
    let second = in_folder(
        &session,
        f,
        &[
            "task",
            "claim",
            &ids[1],
            "--holder",
            "s2",
            "--writes",
            "src/team/routes.ts",
        ],
    );
    assert_eq!(second["holder"], "s2", "the overlapping claim is granted");
    assert_eq!(
        second["overlaps"],
        json!([{ "task": ids[0], "holder": "s1", "paths": ["src/team/routes.ts"] }])
    );
    let items = session.run_json(&["call", "overseer.collisions"])["items"].clone();
    let named: Vec<&str> = items
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["task"].as_str())
        .collect();
    assert!(
        named.contains(&ids[0].as_str()) && named.contains(&ids[1].as_str()),
        "each Overseer sees the other task may conflict: {items}"
    );
    for i in items.as_array().unwrap() {
        let other = if i["task"] == ids[0].as_str() { 1 } else { 0 };
        assert_eq!(i["claimedBy"], ids[other].as_str(), "{items}");
    }
}

#[test]
fn an_array_flag_takes_a_json_array_or_one_value_per_flag() {
    let session = Session::new();
    let folder = project(&session, "flags");
    let f = folder.path();
    let writes = |args: &[&str]| {
        let mut all = vec!["task", "create", "t"];
        all.extend_from_slice(args);
        in_folder(&session, f, &all)["task"]["fields"]["writes"].clone()
    };
    assert_eq!(
        writes(&["--writes", r#"["NOTES.md","src/**"]"#]),
        json!(["NOTES.md", "src/**"])
    );
    assert_eq!(writes(&[r#"--writes=["NOTES.md"]"#]), json!(["NOTES.md"]));
    assert_eq!(
        writes(&["--writes", "a.md", "--writes", "b.md"]),
        json!(["a.md", "b.md"])
    );
    assert_eq!(
        writes(&["--writes", "[id].md"]),
        json!(["[id].md"]),
        "a word that is not a JSON array is one path"
    );
}

#[test]
fn task_created_carries_the_new_tasks_key() {
    let session = Session::new();
    let folder = project(&session, "Keys");
    let (mut reader, mut writer) = session.operator_socket();
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe"}}"#
    )
    .unwrap();
    read(&mut reader);
    let made = in_folder(&session, folder.path(), &["task", "create", "a"]);
    let key = made["task"]["key"].as_str().unwrap().to_owned();
    loop {
        let msg = read(&mut reader);
        if msg["method"] == "event" && msg["params"]["type"] == "task.created" {
            assert_eq!(msg["params"]["key"], key.as_str());
            break;
        }
    }
}
