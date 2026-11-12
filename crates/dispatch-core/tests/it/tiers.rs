//! Step 7: a session token acts as that session and nothing more.

use serde_json::Value;

use crate::common::Session;

fn json(out: &std::process::Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn refused(out: &std::process::Output) -> String {
    assert_eq!(out.status.code(), Some(77), "forbidden");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_session_token_cannot_act_as_the_operator_or_on_another_session() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (a, token) = session.token_terminal();
    let (b, _) = session.token_terminal();

    // A session sees who else is here, and labels itself.
    let listed = json(&session.run_as(&token, &["session", "list", "--json"]));
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 2);
    let labelled =
        json(&session.run_as(&token, &["session", "label", "--label", "mine", "--json"]));
    assert_eq!(labelled["id"], a);

    // It may not act as the operator.
    let err = refused(&session.run_as(&token, &["project", "list"]));
    assert!(err.contains("needs the operator"), "{err}");
    refused(&session.run_as(&token, &["terminal", "kill", &b]));
    // Nor on another session's things.
    refused(&session.run_as(&token, &["session", "label", &b, "not yours"]));

    // A token that is not known, or whose session ended, is refused.
    refused(&session.run_as("dst_nope", &["session", "list"]));
    session.run_json(&["terminal", "kill", &a]);
    let err = refused(&session.run_as(&token, &["session", "list"]));
    assert!(err.contains("ended"), "{err}");
}
