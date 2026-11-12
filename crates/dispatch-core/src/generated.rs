//! Checks that the committed schema files match the method table.
//!
//! `schema/dispatch.openrpc.json` is generated; `just generate` rewrites it
//! (these tests write it when `UPDATE_GENERATED=1`). The released schema is
//! copied by hand at a release and only ever compared against.

use std::fmt::Write as _;
use std::path::PathBuf;

use serde_json::Value;

fn repo_file(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

/// Compare `path` with `expected`, or rewrite it when asked to.
pub fn check_generated(path: &str, expected: &str) {
    let file = repo_file(path);
    if std::env::var_os("UPDATE_GENERATED").is_some() {
        std::fs::write(&file, expected).unwrap();
        return;
    }
    let actual = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(
        actual == expected,
        "{path} is stale. Run `just generate` and commit the result."
    );
}

fn pretty(doc: &Value) -> String {
    serde_json::to_string_pretty(doc).unwrap() + "\n"
}

#[test]
fn generated_schema_is_current() {
    check_generated(
        "schema/dispatch.openrpc.json",
        &pretty(&crate::methods::openrpc()),
    );
}

#[test]
fn the_api_only_grows() {
    let released = std::fs::read_to_string(repo_file("schema/released.openrpc.json")).unwrap();
    let released: Value = serde_json::from_str(&released).unwrap();
    let breaks = kernel::compat::breaking_changes(&released, &crate::methods::openrpc());
    assert!(
        breaks.is_empty(),
        "this change would break clients of the released API:\n  - {}\n\
         Add instead of changing: new params optional, old fields kept.",
        breaks.join("\n  - ")
    );
}

/// The test above catches a real break: drop a result field from the
/// current schema and it fails, naming the field.
#[test]
fn the_only_grows_test_names_what_broke() {
    let released = crate::methods::openrpc();
    let mut current = released.clone();
    let list = current["methods"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|m| m["name"] == "project.list")
        .unwrap();
    let project = &mut list["result"]["schema"]["properties"]["projects"]["items"];
    project["properties"]
        .as_object_mut()
        .unwrap()
        .remove("path");
    let breaks = kernel::compat::breaking_changes(&released, &current);
    assert_eq!(
        breaks,
        ["`project.list` result.projects[] field `path` was removed"]
    );

    let mut current = released.clone();
    let add = current["methods"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|m| m["name"] == "project.add")
        .unwrap();
    add["params"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "name": "owner", "required": true, "schema": { "type": "string" }
        }));
    let breaks = kernel::compat::breaking_changes(&released, &current);
    assert_eq!(breaks, ["`project.add` has a new required param `owner`"]);
}

/// The table of events in `schema/README.md`, between its markers.
fn events_table(doc: &Value) -> String {
    let mut out = String::from("| Event | Fields | Apply to the snapshot |\n| --- | --- | --- |\n");
    for event in doc["x-events"].as_array().into_iter().flatten() {
        let fields: Vec<String> = event["schema"]["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, _)| format!("`{name}`"))
            .collect();
        let _ = writeln!(
            out,
            "| `{}` | {} | {} |",
            event["name"].as_str().unwrap_or(""),
            fields.join(", "),
            event["apply"].as_str().unwrap_or("")
        );
    }
    out
}

#[test]
fn generated_events_table_is_current() {
    const START: &str = "<!-- events:start -->\n";
    const END: &str = "<!-- events:end -->";
    let readme = std::fs::read_to_string(repo_file("schema/README.md")).unwrap();
    let (head, rest) = readme.split_once(START).expect("the start marker");
    let (_, tail) = rest.split_once(END).expect("the end marker");
    let expected = format!(
        "{head}{START}{}{END}{tail}",
        events_table(&crate::methods::openrpc())
    );
    check_generated("schema/README.md", &expected);
}
