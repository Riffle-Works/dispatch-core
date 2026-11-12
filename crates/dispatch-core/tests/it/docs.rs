//! Phase 10, docs: team docs in the line, personal docs on the machine,
//! end to end through the CLI.

use std::path::Path;

use serde_json::Value;

use crate::common::Session;

/// A project folder registered with the session's core, and its id.
fn project(session: &Session, name: &str) -> (tempfile::TempDir, String) {
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let path = folder.path().to_str().unwrap().to_owned();
    let added = session.run_json(&["project", "add", &path, "--name", name]);
    let id = added["id"].as_str().unwrap().to_owned();
    (folder, id)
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
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Every command the project's line holds, as JSON text.
fn line(session: &Session, project: &str) -> String {
    let db = session.dir().join("projects").join(format!("{project}.db"));
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut stmt = conn
        .prepare("SELECT command FROM commands ORDER BY n")
        .unwrap();
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    rows.join("\n")
}

#[test]
fn a_personal_doc_never_appears_in_the_line() {
    let session = Session::new();
    let (folder, id) = project(&session, "p");
    let f = folder.path();
    run(
        &session,
        f,
        &["doc", "create", "Team notes", "--body", "shared text"],
    );
    let mine = run(
        &session,
        f,
        &[
            "doc",
            "create",
            "My notes",
            "--body",
            "private text",
            "--scope",
            "personal",
        ],
    );
    assert_eq!(mine["doc"]["handle"], "~my-notes");
    let text = line(&session, &id);
    assert!(text.contains("shared text"));
    assert!(
        !text.contains("private text"),
        "a personal doc entered the line"
    );
    let read = run(&session, f, &["doc", "get", "~my-notes"]);
    assert_eq!(read["text"], "private text");
    let listed = run(&session, f, &["doc", "list"]);
    assert_eq!(listed["docs"].as_array().unwrap().len(), 2);
}

#[test]
fn a_runs_prompt_lists_the_docs_its_task_links() {
    let session = Session::new();
    let (folder, _) = project(&session, "p");
    let f = folder.path();
    let parent = run(
        &session,
        f,
        &["task", "create", "Milestone", "--kind", "milestone"],
    );
    let parent = parent["task"]["id"].as_str().unwrap().to_owned();
    let task = run(
        &session,
        f,
        &["task", "create", "Do it", "--parent", &parent],
    );
    let task = task["task"]["id"].as_str().unwrap().to_owned();
    let spec = format!(r#"{{"target":"task:{task}","rel":"spec"}}"#);
    run(
        &session,
        f,
        &[
            "doc",
            "create",
            "Auth spec",
            "--body",
            "Signed tokens.\n",
            "--links",
            &spec,
        ],
    );
    let plan = format!(r#"{{"target":"task:{parent}","rel":"plan"}}"#);
    run(
        &session,
        f,
        &[
            "doc",
            "create",
            "Milestone plan",
            "--body",
            "Five steps.\n",
            "--links",
            &plan,
        ],
    );
    let prompt = run(&session, f, &["doc", "prompt", &task]);
    let text = prompt["text"].as_str().unwrap();
    assert!(text.starts_with("## Docs\n"), "{text}");
    assert!(
        text.contains("- spec · auth-spec · draft · rev 1 · 1 KB: Auth spec: Signed tokens."),
        "{text}"
    );
    assert!(
        text.contains(
            "- parent plan · milestone-plan · draft · rev 1 · 1 KB: Milestone plan: Five steps."
        ),
        "{text}"
    );
    let other = run(&session, f, &["task", "create", "Unrelated"]);
    let other = other["task"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        run(&session, f, &["doc", "prompt", &other])["text"],
        Value::Null
    );
}

#[test]
fn an_agent_saves_a_plan_and_another_reads_it() {
    let session = Session::new();
    let (folder, _) = project(&session, "p");
    let f = folder.path();
    let task = run(&session, f, &["task", "create", "Build it"]);
    let task = task["task"]["id"].as_str().unwrap().to_owned();
    let links = format!(r#"{{"target":"task:{task}","rel":"plan"}}"#);
    let saved = run(
        &session,
        f,
        &[
            "doc",
            "create",
            "Build plan",
            "--body",
            "# Plan\n## Steps\none\n",
            "--links",
            &links,
            "--author",
            "run:r-1",
        ],
    );
    assert_eq!(saved["doc"]["unreviewed"], true);
    let found = run(&session, f, &["doc", "list", "--task", &task]);
    let slug = found["docs"][0]["slug"].as_str().unwrap().to_owned();
    let read = run(&session, f, &["doc", "get", &format!("{slug}#steps")]);
    assert_eq!(read["text"], "## Steps\none\n");
    let hits = run(&session, f, &["doc", "search", "steps"]);
    assert_eq!(hits["hits"][0]["anchor"], "steps");
}

#[test]
fn an_agents_edit_to_an_accepted_doc_waits_for_a_person() {
    let session = Session::new();
    let (folder, _) = project(&session, "p");
    let f = folder.path();
    run(
        &session,
        f,
        &["doc", "create", "Spec", "--body", "# Spec\n## API\nv1\n"],
    );
    run(&session, f, &["doc", "status", "spec", "accepted"]);
    let ops = r###"{"op":"replace_section","section":"## API","text":"v2"}"###;
    let proposed = run(
        &session,
        f,
        &[
            "doc",
            "edit",
            "spec",
            "--ops",
            ops,
            "--author",
            "agent:a/claude",
        ],
    );
    assert_eq!(proposed["outcome"], "proposed");
    assert_eq!(
        run(&session, f, &["doc", "get", "spec"])["text"],
        "# Spec\n## API\nv1\n"
    );
    let proposal = proposed["proposal"].as_str().unwrap();
    let approved = run(
        &session,
        f,
        &["doc", "decide", "spec", proposal, "--approve"],
    );
    assert_eq!(approved["outcome"], "approved");
    assert_eq!(
        run(&session, f, &["doc", "get", "spec"])["text"],
        "# Spec\n## API\nv2\n"
    );
}

#[test]
fn a_person_cannot_be_claimed_in_params() {
    let session = Session::new();
    let (folder, _) = project(&session, "p");
    let out = session
        .command()
        .current_dir(folder.path())
        .args([
            "doc",
            "create",
            "Spec",
            "--body",
            "x",
            "--author",
            "human:bob",
            "--json",
        ])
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
