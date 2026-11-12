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

#[test]
fn a_session_process_that_skips_auth_cannot_act_as_the_operator() {
    use std::io::{BufRead, BufReader, Write};
    let session = Session::new();
    let _core = session.start_foreground();
    let (id, _) = session.token_terminal();

    // A program in a terminal opens the socket itself and presents nothing.
    let stream = std::os::unix::net::UnixStream::connect(session.socket()).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut ask = |line: &str| {
        writeln!(writer, "{line}").unwrap();
        let mut answer = String::new();
        reader.read_line(&mut answer).unwrap();
        serde_json::from_str::<Value>(&answer).unwrap()
    };
    for method in ["project.list", "terminal.list", "session.list", "core.stop"] {
        let answer = ask(&format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{}}}}"#
        ));
        assert_eq!(
            answer["error"]["data"]["kind"], "forbidden",
            "{method}: {answer}"
        );
    }
    let wrong =
        ask(r#"{"jsonrpc":"2.0","id":2,"method":"core.auth","params":{"token":"dot_guess"}}"#);
    assert_eq!(wrong["error"]["data"]["kind"], "forbidden");

    // The operator token is never in a session's environment.
    let env = session.run_json(&["terminal", "run", "--wait", "env"]);
    let read = session.run_json(&[
        "terminal",
        "read",
        env["id"].as_str().unwrap(),
        "--history",
        "200",
    ]);
    let text = read.to_string();
    let operator = std::fs::read_to_string(session.dir().join("operator.token")).unwrap();
    assert!(!text.contains(operator.trim()), "the operator token leaked");
    assert!(
        text.contains("DISPATCH_SESSION_TOKEN"),
        "its own token is there"
    );
    session.run_json(&["terminal", "kill", &id]);
}

#[test]
fn a_session_token_is_never_written_to_disk() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (id, token) = session.token_terminal();
    let dir = session.dir().join("terminals").join(&id);
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let bytes = std::fs::read(&path).unwrap_or_default();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(&token),
            "{} holds the token",
            path.display()
        );
    }
    session.run_json(&["terminal", "kill", &id]);
}

#[test]
fn the_cli_inside_a_session_never_falls_back_to_the_operator_token() {
    let session = Session::new();
    let _core = session.start_foreground();
    // A program in a terminal that drops its session token and calls the CLI.
    let script = format!(
        "unset DISPATCH_SESSION_TOKEN; {} project list; echo exit=$?",
        crate::common::BIN
    );
    let t = session.run_json(&["terminal", "run", "--wait", &script]);
    let read = session.run_json(&["terminal", "read", t["id"].as_str().unwrap()]);
    let text = read["screen"].to_string();
    assert!(text.contains("exit=77"), "refused as forbidden: {text}");
}

#[test]
fn a_run_reaches_only_its_own_projects_team_docs_and_memory() {
    let session = Session::new();
    let _core = session.start_foreground();
    let add = |dir: &tempfile::TempDir| {
        session.run_json(&["project", "add", dir.path().to_str().unwrap()])["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (mine_dir, other_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mine, other) = (add(&mine_dir), add(&other_dir));
    let (_, token) = session.token_terminal_in(Some(mine_dir.path()));
    let call =
        |method: &str, params: String| session.run_as(&token, &["call", method, &params, "--json"]);

    // Its own project's team docs and memory.
    let docs = json(&call("doc.list", format!(r#"{{"project":"{mine}"}}"#)));
    assert!(docs["docs"].is_array(), "{docs}");
    json(&call(
        "memory.search",
        format!(r#"{{"project":"{mine}","query":"x"}}"#),
    ));

    // Not another project, nor its person's personal docs, nor deciding.
    refused(&call("doc.list", format!(r#"{{"project":"{other}"}}"#)));
    let personal = format!(r#"{{"project":"{mine}","doc":"~notes","body":"x","base":0}}"#);
    refused(&call("doc.save", personal));
    refused(&call(
        "doc.decide",
        format!(r#"{{"project":"{mine}","id":"d-1","accept":true}}"#),
    ));
    refused(&call("overseer.attention", "{}".into()));
    refused(&call(
        "overseer.grant",
        r#"{"kind":"requeue","minutes":5}"#.into(),
    ));
}
