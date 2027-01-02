//! Phase 12: who leads a project, what the Overseer reads, and grants.

mod actions;
mod attach;
mod automations;
mod brief;
mod care;
mod commands;
mod compaction;
mod context;
mod delegate;
mod end;
pub(crate) mod first;
mod held;
mod links;
mod person;
mod policy;
mod quiet;
mod reach;
mod reads;
mod remember;
mod requests;
mod restart;
mod routing;
mod scopes;
mod starts;
mod stuck;
mod survey;
pub(crate) mod talk;
mod tools;
mod usage;
mod waiting;

use crate::common::Session;

#[test]
fn naming_a_lead_is_compare_and_set_and_grants_expire_on_revoke() {
    let session = Session::new();
    let folder = tempfile::tempdir().unwrap();
    let project = session.run_json(&["project", "add", folder.path().to_str().unwrap()])["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // This core leads when none did; a racing naming that missed it loses.
    let named = session.run_json(&[
        "call",
        "overseer.lead",
        &format!(r#"{{"project":"{project}"}}"#),
    ]);
    let me = named["lead"].as_str().unwrap().to_owned();
    let stale = session.run(&[
        "call",
        "overseer.lead",
        &format!(r#"{{"project":"{project}","core":"other"}}"#),
        "--json",
    ]);
    assert!(
        !stale.status.success(),
        "a naming that missed the lead loses"
    );
    let moved = session.run_json(&[
        "call",
        "overseer.lead",
        &format!(r#"{{"project":"{project}","core":"other","previous":"{me}"}}"#),
    ]);
    assert_eq!(moved["lead"], "other");

    // A core whose Overseer is off is never named.
    session.run_json(&["call", "overseer.willing", r#"{"willing":false}"#]);
    assert_eq!(
        session.run_json(&["call", "overseer.status"])["willing"],
        false
    );
    let unwilling = session.run(&[
        "call",
        "overseer.lead",
        &format!(r#"{{"project":"{project}","previous":"other"}}"#),
        "--json",
    ]);
    assert!(
        !unwilling.status.success(),
        "an unwilling core is not named"
    );

    // Nothing is stuck or colliding on an empty board.
    assert_eq!(
        session.run_json(&["call", "overseer.stuck"])["items"],
        serde_json::json!([])
    );
    assert_eq!(
        session.run_json(&["call", "overseer.collisions"])["items"],
        serde_json::json!([])
    );
    let attention = session.run_json(&["call", "overseer.attention"]);
    assert_eq!(attention["gates"], serde_json::json!([]));

    // A grant is in force until revoked; an unknown kind is refused.
    let granted = session.run_json(&[
        "call",
        "overseer.grant",
        r#"{"kind":"requeue","minutes":30}"#,
    ]);
    assert!(granted["grants"]["requeue"].as_i64().is_some());
    let bogus = session.run(&[
        "call",
        "overseer.grant",
        r#"{"kind":"delete-repo","minutes":5}"#,
        "--json",
    ]);
    assert!(!bogus.status.success());
    let revoked = session.run_json(&["call", "overseer.revoke", r#"{"kind":"requeue"}"#]);
    assert_eq!(revoked["grants"], serde_json::json!({}));
}
