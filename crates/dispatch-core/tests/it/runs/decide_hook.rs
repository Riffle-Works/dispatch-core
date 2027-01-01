//! The run's hook when the core cannot decide: in a run that bypasses
//! Claude Code's own prompts nothing else would ask, so it must say no.

use std::io::Write;
use std::process::Stdio;

#[test]
fn a_hook_that_cannot_learn_the_decision_denies_the_call() {
    let session = crate::common::Session::new();
    // The caller is no run's session, so the core refuses to decide.
    let _core = session.start_foreground();
    let mut hook = session
        .command()
        .arg("run-hook")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    hook.stdin
        .take()
        .unwrap()
        .write_all(br#"{"tool_name":"Bash","tool_input":{"command":"git push --force"}}"#)
        .unwrap();
    let out = hook.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let said: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        said["hookSpecificOutput"]["permissionDecision"], "deny",
        "{said}"
    );
    assert!(said.to_string().contains("could not decide"), "{said}");
}
