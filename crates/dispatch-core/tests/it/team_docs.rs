//! Docs and memory in a project whose home is a team's server: saving one
//! answers with what was made, at once and also with the server out of reach.

use serde_json::{Value, json};

use crate::server::wait_until;
use crate::team_sessions::{refused, team};

/// The first of `key` in a listing, once there is one.
fn first(listed: &Value, key: &str) -> Value {
    listed[key][0].clone()
}

#[test]
fn saving_a_doc_in_a_shared_project_answers_with_the_doc() {
    let t = team();
    let made = t
        .bob
        .run(&["doc", "create", "Release steps", "--body", "one"]);
    let slug = made["doc"]["slug"].as_str().unwrap();
    assert_eq!(slug, "release-steps", "{made}");

    // Read back at once, before the server lined it up.
    assert_eq!(t.bob.run(&["doc", "get", slug])["text"], "one");
    let saved = t
        .bob
        .run(&["doc", "save", slug, "--base", "1", "--body", "two"]);
    assert_eq!(saved["doc"]["rev"], 2, "{saved}");

    wait_until("alice to have the edit", || {
        first(&t.alice.run(&["doc", "list"]), "docs")["rev"] == 2
    });
    assert_eq!(t.alice.run(&["doc", "get", slug])["text"], "two");
    let listed = t.alice.run(&["doc", "list"]);
    assert_eq!(listed["docs"].as_array().unwrap().len(), 1, "{listed}");
}

#[test]
fn a_doc_edit_refused_in_a_shared_project_says_why() {
    let t = team();
    t.bob
        .run(&["doc", "create", "Release steps", "--body", "one"]);
    let said = refused(
        &t.bob,
        "doc.save",
        &json!({ "project": "work", "doc": "release-steps", "body": "x", "base": 9 }),
    );
    assert!(!said.contains("internal"), "{said}");
}

#[test]
fn saving_a_lesson_in_a_shared_project_answers_with_the_entry() {
    let t = team();
    let args = ["memory", "save", "Pin the toolchain", "--kind", "hazard"];
    let saved = t.bob.run(&args);
    assert_eq!(
        saved["entry"]["entry"]["title"], "Pin the toolchain",
        "{saved}"
    );
    wait_until("alice to have the lesson", || {
        first(&t.alice.run(&["memory", "list"]), "entries")["entry"]["title"] == "Pin the toolchain"
    });
}
