//! `run.diff`: a run's changes against its base, from its worktree and,
//! once it landed, from the commits it recorded.

use serde_json::{Value, json};

use super::Repo;

fn file<'a>(diff: &'a Value, path: &str) -> &'a Value {
    diff["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == path)
        .unwrap_or_else(|| panic!("no {path}: {diff:#}"))
}

#[test]
fn a_runs_diff_lists_each_file_with_counts_and_hunks_before_and_after_landing() {
    let repo = Repo::new("landing:\n  local: true\n");
    let task = repo.task("Edit two files", &[]);
    let script = json!({ "work": [
        { "write": "README.md", "content": "one\nTWO\nthree\n" },
        { "write": "src/b.txt", "content": "b1\nb2\n" },
        { "write": "logo.bin", "content": "PNG\u{0}\u{1}\u{2}binary" },
        { "commit": "Edit two files" },
    ] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    repo.wait_state(&run, "ready");

    let diff = repo.call("run.diff", &json!({ "run": run }));
    assert_eq!(diff["truncated"], false);
    assert_eq!(diff["files"].as_array().unwrap().len(), 3, "{diff:#}");
    let readme = file(&diff, "README.md");
    assert_eq!(readme["status"], "modified");
    assert_eq!(
        (readme["additions"].as_u64(), readme["deletions"].as_u64()),
        (Some(1), Some(1))
    );
    let lines = &readme["hunks"][0]["lines"];
    assert!(
        readme["hunks"][0]["header"]
            .as_str()
            .unwrap()
            .starts_with("@@ -1,3 +1,3 @@")
    );
    assert_eq!(
        lines,
        &json!([{ "kind": "context", "text": "one" }, { "kind": "remove", "text": "two" },
                { "kind": "add", "text": "TWO" }, { "kind": "context", "text": "three" }])
    );
    let b = file(&diff, "src/b.txt");
    assert_eq!(b["status"], "added");
    assert_eq!(b["additions"], 2);
    assert_eq!(b["hunks"][0]["lines"][1]["text"], "b2");
    let logo = file(&diff, "logo.bin");
    assert_eq!(logo["binary"], true);
    assert_eq!(logo["hunks"], json!([]), "no content for a binary file");

    repo.call("run.merge", &json!({ "run": run }));
    let landed = repo.wait_state(&run, "landed");
    crate::common::wait_for(|| repo.log_text(&run).contains("worktree and branch removed"));
    assert!(!std::path::Path::new(landed["worktree"]["path"].as_str().unwrap()).exists());
    let after = repo.call("run.diff", &json!({ "run": run }));
    assert_eq!(after["head"], landed["landed"]);
    assert_eq!(
        after["files"], diff["files"],
        "the same changes, from the commits"
    );
}

#[test]
fn a_huge_diff_is_truncated_but_every_file_is_listed() {
    let repo = Repo::new("");
    let task = repo.task("Generate a lot", &[]);
    let big = "line\n".repeat(30_000);
    let script = json!({ "work": [
        { "write": "big.txt", "content": big },
        { "write": "small.txt", "content": "s\n" },
        { "commit": "Generate" },
    ] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    repo.wait_state(&run, "ready");
    let diff = repo.call("run.diff", &json!({ "run": run }));
    assert_eq!(diff["truncated"], true);
    assert_eq!(
        file(&diff, "big.txt")["additions"],
        30_000,
        "counts stay exact"
    );
    assert_eq!(file(&diff, "small.txt")["additions"], 1);
    let shown: usize = diff["files"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|f| f["hunks"].as_array().unwrap())
        .map(|h| h["lines"].as_array().unwrap().len())
        .sum();
    assert!(shown <= 20_000, "{shown}");

    // Another run's session may not read it.
    let other = repo.task("Peek", &[]);
    let peek = json!({ "work": [{ "core": "run.diff", "params": { "run": run } }] });
    let nosy = repo.start(&other, "claude", &peek, &json!({}));
    repo.wait_run(&nosy, |r| {
        !matches!(r["state"].as_str(), Some("starting" | "working"))
    });
    let log = repo.log_text(&nosy);
    assert!(log.contains("reads only its own run's diff"), "{log}");
}
