//! J1–J3 through the board: a fake GitHub drives linking and moving.

use integrate::github::Github;
use integrate::http::Canned;
use kernel::methods::{Caller, Ctx, Transport};
use serde_json::{Value, json};

use super::Core;
use crate::methods::sync::github_links::{link_commits, link_pulls};
use crate::methods::sync::local::BoardLocal;
use crate::methods::task::board::Board;

const NO_CI: [(u16, &str); 2] = [
    (200, r#"{"statuses":[],"total_count":0}"#),
    (200, r#"{"check_runs":[],"total_count":0}"#),
];

fn pull(state: &str, merged: bool, extra: &Value) -> String {
    let mut v = json!({
        "number": 9, "title": "Login", "body": "", "state": state,
        "html_url": "https://github.com/a/b/pull/9",
        "user": { "login": "octocat" },
        "author_association": "MEMBER",
        "head": { "ref": "wyat/p-1-login", "sha": "abc123" },
        "merged_at": if merged { json!("2026-12-01T00:00:00Z") } else { Value::Null },
    });
    for (k, x) in extra.as_object().into_iter().flatten() {
        v[k] = x.clone();
    }
    v.to_string()
}

/// One sync's linking with GitHub answering `answers` in order.
fn pass(core: &Core, config: &Value, answers: Vec<(u16, String)>, commits: bool) -> Vec<String> {
    let ctx = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel: &core.kernel,
        stream: None,
    };
    let board = Board {
        homes: core.homes.clone(),
        links: crate::links::Links::new(&std::env::temp_dir()),
        sessions: sessions::Sessions::new("me".into(), sessions::STALL_AFTER),
    };
    let project = Board::project(&ctx, "p").unwrap();
    let model = home::model::StatusModel::default();
    let mut local = BoardLocal {
        board: &board,
        ctx: &ctx,
        project: &project,
        model: &model,
        elsewhere: std::collections::BTreeMap::new(),
    };
    let github = Github::new(Canned::new(answers), "t", "a/b");
    let mut s = integrate::engine::Summary::default();
    if commits {
        link_commits(&github, &mut local, "P", config, &model, &mut s);
    } else {
        link_pulls(&github, &mut local, "P", config, &model, &mut s);
    }
    s.errors
}

fn pulls(open: &[String], closed: &[String]) -> Vec<(u16, String)> {
    let mut out = vec![
        (200, format!("[{}]", open.join(","))),
        (200, format!("[{}]", closed.join(","))),
    ];
    if !open.is_empty() {
        out.extend(NO_CI.map(|(c, b)| (c, b.to_owned())));
    }
    out
}

#[test]
fn a_pull_request_naming_a_key_links_and_moves_its_task() {
    let core = Core::new();
    let t = core.call(
        "task.create",
        json!({ "project": "p", "title": "Login", "status": "ready" }),
    );
    let id = t["task"]["id"].as_str().unwrap().to_owned();
    assert_eq!(t["task"]["key"], "P-1");
    let field = |f: &str| core.task(&id)["fields"][f].clone();

    // Opened on a branch naming P-1: linked, and the task starts.
    let open = pull("open", false, &json!({}));
    let errors = pass(
        &core,
        &Value::Null,
        pulls(std::slice::from_ref(&open), &[]),
        false,
    );
    assert_eq!(errors, Vec::<String>::new());
    assert_eq!(field("pullRequest")["number"], 9);
    assert_eq!(field("pullRequest")["state"], "open");
    assert_eq!(field("status"), "working");

    // A person moves it back to ready; the same state is no event.
    core.call(
        "task.set",
        json!({ "project": "p", "id": id, "status": "ready" }),
    );
    pass(&core, &Value::Null, pulls(&[open], &[]), false);
    assert_eq!(field("status"), "ready");

    // A reviewer is asked: the task goes to review.
    let review = pull(
        "open",
        false,
        &json!({ "requested_reviewers": [{ "login": "ana" }] }),
    );
    pass(&core, &Value::Null, pulls(&[review], &[]), false);
    assert_eq!(field("status"), "review");
    assert_eq!(field("pullRequest")["reviewers"], json!(["ana"]));

    // Merged: it lands.
    let merged = pull("closed", true, &json!({}));
    pass(&core, &Value::Null, pulls(&[], &[merged]), false);
    assert_eq!(field("pullRequest")["state"], "merged");
    assert_eq!(field("status"), "landed");
}

#[test]
fn refs_only_links_and_automation_can_be_turned_off() {
    let core = Core::new();
    let t = core.call(
        "task.create",
        json!({ "project": "p", "title": "Login", "status": "ready" }),
    );
    let id = t["task"]["id"].as_str().unwrap().to_owned();
    let field = |f: &str| core.task(&id)["fields"][f].clone();
    let refs = pull(
        "closed",
        true,
        &json!({ "head": { "ref": "other", "sha": "abc" }, "body": "Refs P-1" }),
    );
    pass(&core, &Value::Null, pulls(&[], &[refs]), false);
    assert_eq!(field("pullRequest")["number"], 9);
    assert_eq!(field("status"), "ready");

    let core = Core::new();
    let t = core.call("task.create", json!({ "project": "p", "title": "L" }));
    let id = t["task"]["id"].as_str().unwrap().to_owned();
    let before = core.task(&id)["fields"]["status"].clone();
    let off = json!({ "githubAutomation": false });
    pass(
        &core,
        &off,
        pulls(&[], &[pull("closed", true, &json!({}))]),
        false,
    );
    assert_eq!(core.task(&id)["fields"]["pullRequest"]["state"], "merged");
    assert_eq!(core.task(&id)["fields"]["status"], before);
}

#[test]
fn an_outsiders_open_pull_request_moves_nothing() {
    let core = Core::new();
    let t = core.call(
        "task.create",
        json!({ "project": "p", "title": "Login", "status": "ready" }),
    );
    let id = t["task"]["id"].as_str().unwrap().to_owned();
    let fork = pull("open", false, &json!({ "author_association": "NONE" }));
    // No CI is read for it either: only the two lists are answered.
    let answers = vec![(200, format!("[{fork}]")), (200, "[]".to_owned())];
    assert_eq!(
        pass(&core, &Value::Null, answers, false),
        Vec::<String>::new()
    );
    assert_eq!(core.task(&id)["fields"]["pullRequest"], Value::Null);
    assert_eq!(core.task(&id)["fields"]["status"], "ready");
}

#[test]
fn a_commit_naming_a_key_is_recorded_once_and_fixes_closes() {
    let core = Core::new();
    let t = core.call(
        "task.create",
        json!({ "project": "p", "title": "Login", "status": "working" }),
    );
    let id = t["task"]["id"].as_str().unwrap().to_owned();
    let commits = json!([
        { "sha": "c2", "html_url": "u2", "commit": { "message": "Fixes P-1\n\nmore" } },
        { "sha": "c1", "html_url": "u1", "commit": { "message": "Start on p-1" } },
    ])
    .to_string();
    let answers = || {
        vec![
            (200, r#"{"default_branch":"main"}"#.to_owned()),
            (200, commits.clone()),
        ]
    };
    assert_eq!(
        pass(&core, &Value::Null, answers(), true),
        Vec::<String>::new()
    );
    let task = core.task(&id);
    let shas: Vec<&str> = task["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["entry"]["commit"]["sha"].as_str())
        .collect();
    assert_eq!(shas, ["c1", "c2"]);
    assert_eq!(task["fields"]["status"], "landed");

    // Seen again: no second record, and a reopened task stays open.
    core.call(
        "task.set",
        json!({ "project": "p", "id": id, "status": "working" }),
    );
    pass(&core, &Value::Null, answers(), true);
    let task = core.task(&id);
    let count = task["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["entry"]["commit"].is_object())
        .count();
    assert_eq!(count, 2);
    assert_eq!(task["fields"]["status"], "working");
}
