//! Phase 10, memory: lessons reach the next run's prompt, and the memory
//! files agents keep round-trip.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use crate::common::Session;

fn project(session: &Session, name: &str) -> tempfile::TempDir {
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let path = folder.path().to_str().unwrap().to_owned();
    session.run_json(&["project", "add", &path, "--name", name]);
    folder
}

fn run(session: &Session, folder: &Path, args: &[&str]) -> Value {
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
        "{args:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn prompt(session: &Session, folder: &Path, task: &str) -> String {
    run(session, folder, &["memory", "prompt", task])["text"]
        .as_str()
        .unwrap_or("")
        .to_owned()
}

#[test]
fn a_lesson_one_run_saves_reaches_the_next_runs_prompt() {
    let session = Session::new();
    let folder = project(&session, "p");
    let f = folder.path();
    let task = run(&session, f, &["task", "create", "Fix the pnpm install"]);
    let task = task["task"]["id"].as_str().unwrap().to_owned();
    let lesson = "pnpm 11 ignores onlyBuiltDependencies";
    let saved = run(
        &session,
        f,
        &[
            "memory",
            "save",
            lesson,
            "--kind",
            "hazard",
            "--body",
            "use allowBuilds",
            "--applies-to",
            &task,
            "--author",
            "run:r-1",
        ],
    );
    assert_eq!(saved["outcome"], "proposed");
    assert!(
        !prompt(&session, f, &task).contains(lesson),
        "a proposal is not memory"
    );
    let proposal = saved["proposal"].as_str().unwrap();
    run(&session, f, &["memory", "decide", proposal, "--approve"]);
    let text = prompt(&session, f, &task);
    assert!(text.starts_with("## Memory\n"), "{text}");
    assert!(
        text.contains(&format!("- hazard · task: {lesson} (#")),
        "{text}"
    );
    let mine = run(
        &session,
        f,
        &[
            "memory",
            "save",
            "Keep comments terse",
            "--kind",
            "preference",
            "--scope",
            "personal",
            "--author",
            "run:r-2",
        ],
    );
    assert_eq!(mine["outcome"], "active");
    assert!(
        prompt(&session, f, &task).contains("- preference · you · unreviewed: Keep comments terse")
    );

    // A person cannot be claimed in the params.
    let out = session
        .command()
        .current_dir(f)
        .args(["memory", "save", "x", "--kind", "fact"])
        .args(["--author", "human:bob", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(said.contains("cannot be claimed"), "{said}");
}

#[test]
fn memory_files_round_trip_without_loss() {
    let a = Session::new();
    let folder = project(&a, "p");
    let f = folder.path();
    run(
        &a,
        f,
        &[
            "memory",
            "save",
            "Run proto use first",
            "--kind",
            "constraint",
            "--body",
            "# not a heading\n~~~~ nor a fence\nplain",
        ],
    );
    run(
        &a,
        f,
        &[
            "memory",
            "save",
            "Terse comments",
            "--kind",
            "preference",
            "--scope",
            "personal",
            "--body",
            "one or two lines",
        ],
    );
    let dir = tempfile::Builder::new().prefix("mem-").tempdir().unwrap();
    let d = dir.path().to_str().unwrap();
    let out = run(&a, f, &["memory", "export", d]);
    assert_eq!(out["count"], 2);
    assert!(dir.path().join("MEMORY.md").exists());
    let again = run(&a, f, &["memory", "import", d]);
    assert_eq!(
        (again["count"].as_u64(), again["unchanged"].as_u64()),
        (Some(0), Some(2))
    );

    let b = Session::new();
    let other = project(&b, "q");
    let imported = run(&b, other.path(), &["memory", "import", d]);
    assert_eq!(imported["count"], 2);
    let contents = |s: &Session, folder: &Path| -> BTreeSet<(String, String)> {
        run(s, folder, &["memory", "list"])["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["entry"]["title"].as_str().unwrap().to_owned(),
                    e["entry"]["body"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    assert_eq!(contents(&a, f), contents(&b, other.path()));
    let twice = run(&b, other.path(), &["memory", "import", d]);
    assert_eq!(twice["count"], 0, "importing again changes nothing");
}
