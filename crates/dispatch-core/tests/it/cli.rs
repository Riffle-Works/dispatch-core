//! Step 11: people-readable output, `--json`, JSON errors when piped, and a
//! command reference that matches the binary's help.

use serde_json::{Value, json};
use terminals::platform::Canonical as _;

use crate::common::Session;

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `(command words, help text)` for each section of `docs/commands.md`.
fn reference_sections() -> (String, Vec<(String, String)>) {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/commands.md");
    let doc = std::fs::read_to_string(path).unwrap();
    let block = |text: &str| -> String {
        let start = text.find("```text\n").unwrap() + "```text\n".len();
        let end = text[start..].find("```").unwrap();
        text[start..start + end].to_owned()
    };
    let mut parts = doc.split("\n## `dispatch-core ");
    let overview = block(parts.next().unwrap());
    let sections = parts
        .map(|part| {
            let words = part[..part.find('`').unwrap()].to_owned();
            (words, block(part))
        })
        .collect();
    (overview, sections)
}

/// `generated_command_reference_is_current` holds every section of the
/// reference to the help functions, in process. This proves the binary
/// prints those: the overview, a command built in and ones from the method
/// table, asked for both ways. Each ask starts a process, so only a few.
#[test]
fn the_binarys_help_is_what_the_reference_says() {
    let session = Session::new();
    let (overview, sections) = reference_sections();
    assert_eq!(stdout(&session.run(&["help"])), overview);
    for words in ["core stop", "project add", "run start", "help"] {
        let (_, help) = sections.iter().find(|(w, _)| w == words).unwrap();
        let words: Vec<&str> = words.split(' ').collect();
        let asked = [&["help"], words.as_slice()].concat();
        assert_eq!(stdout(&session.run(&asked)), *help, "{asked:?}");
        let asked = [words.as_slice(), &["--help"]].concat();
        assert_eq!(stdout(&session.run(&asked)), *help, "{asked:?}");
    }
    assert!(!session.socket().exists(), "help never starts a core");
}

#[test]
fn output_is_for_people_unless_json_is_asked_for() {
    let session = Session::new();
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let path = folder.path().canonical().unwrap();

    let empty = stdout(&session.run(&["project", "list"]));
    assert!(empty.starts_with("No projects."), "{empty}");

    let mut added = session.run_json(&["project", "add", path.to_str().unwrap(), "--name", "app"]);
    assert_eq!(added["name"], "app");
    added.as_object_mut().unwrap().remove("notice");
    let text = stdout(&session.run(&["project", "list"]));
    let id = added["id"].as_str().unwrap();
    assert_eq!(text.trim_end(), format!("{id}  app  {}", path.display()));

    let list = session.run_json(&["project", "list"]);
    assert_eq!(list, json!({ "projects": [added] }));
    assert!(stdout(&session.run(&["core", "status"])).contains("is running (session test"));
}

#[test]
fn relative_paths_are_resolved_by_the_cli() {
    let session = Session::new();
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let inner = folder.path().join("inner");
    std::fs::create_dir(&inner).unwrap();
    let out = session
        .command()
        .current_dir(folder.path())
        .args(["project", "add", "inner", "--json"])
        .output()
        .unwrap();
    let added: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(added["path"], inner.canonical().unwrap().to_str().unwrap());
}

#[test]
fn errors_are_json_when_piped_and_set_the_exit_code() {
    let session = Session::new();
    let cases: &[(&[&str], &str, i32)] = &[
        (&["project", "remove", "nope"], "not_found", 66),
        (&["project", "add"], "invalid_params", 64),
        (&["project", "add", "/x", "--bogus"], "invalid_params", 64),
        (&["no", "such", "command"], "method_not_found", 64),
        (&["call", "x.y", "{not json"], "invalid_params", 64),
    ];
    for (args, kind, code) in cases {
        let out = session.run(args);
        assert_eq!(out.status.code(), Some(*code), "{args:?}");
        let err: Value = serde_json::from_slice(&out.stderr)
            .unwrap_or_else(|e| panic!("{args:?}: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(err["error"]["kind"], *kind, "{args:?}");
        assert!(
            err["error"]["hint"].as_str().is_some_and(|h| !h.is_empty()),
            "{args:?}"
        );
        assert!(out.stdout.is_empty(), "{args:?} printed a result");
    }
}

#[test]
fn version_and_stop_have_text_and_json_forms() {
    let session = Session::new();
    assert!(stdout(&session.run(&["--version"])).starts_with("dispatch-core "));
    assert!(session.run_json(&["--version"])["version"].is_string());
    assert_eq!(
        stdout(&session.run(&["core", "stop"])).trim(),
        "No core was running."
    );
    session.run_json(&["project", "list"]);
    assert_eq!(stdout(&session.run(&["core", "stop"])).trim(), "Stopped.");
}
