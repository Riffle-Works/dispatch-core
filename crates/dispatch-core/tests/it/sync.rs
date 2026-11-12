//! Phase 10, sync: the line names the one core that syncs a project.

use std::path::Path;

use serde_json::Value;

use crate::common::Session;

fn run(session: &Session, folder: &Path, args: &[&str]) -> (bool, Value) {
    let mut args = args.to_vec();
    args.push("--json");
    let out = session
        .command()
        .current_dir(folder)
        .args(&args)
        .output()
        .unwrap();
    let text = if out.status.success() {
        out.stdout
    } else {
        out.stderr
    };
    (
        out.status.success(),
        serde_json::from_slice(&text).unwrap_or(Value::Null),
    )
}

#[test]
fn a_core_takes_the_sync_role_and_another_must_name_it_to_take_over() {
    let session = Session::new();
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let f = folder.path();
    session.run_json(&["project", "add", f.to_str().unwrap()]);
    let (_, before) = run(&session, f, &["sync", "role"]);
    assert_eq!(before["syncer"], Value::Null);
    let (ok, taken) = run(&session, f, &["sync", "take"]);
    assert!(ok);
    assert_eq!(taken["mine"], true);
    let me = taken["thisCore"].as_str().unwrap().to_owned();
    let (ok, _) = run(&session, f, &["sync", "take", "--from", "core-elsewhere"]);
    assert!(!ok, "naming the wrong holder is refused");
    let (ok, released) = run(&session, f, &["sync", "release"]);
    assert!(ok);
    assert_eq!(released["syncer"], Value::Null);
    assert_eq!(released["thisCore"], me.as_str());
}
