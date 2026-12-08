//! O3: a personal API token over the socket reads, and a read token is
//! refused on `task.set`.

use std::io::{BufRead, BufReader, Write};

use serde_json::{Value, json};

use crate::common::Session;

#[test]
fn a_read_token_over_the_socket_reads_and_is_refused_on_task_set() {
    let session = Session::new();
    let _core = session.start_foreground();
    let project = tempfile::tempdir().unwrap();
    let path = project.path().to_string_lossy().into_owned();
    session.run_json(&["project", "add", &path, "--name", "p"]);
    let made = session.run_json(&["task", "create", "--project", "p", "--title", "T"]);
    let id = made["task"]["id"].as_str().unwrap().to_owned();
    let token = session.run_json(&["token", "create", "script", "read"]);
    let token = token["token"].as_str().unwrap().to_owned();

    let stream = terminals::platform::connect(&session.socket()).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut ask = |method: &str, params: Value| {
        let line = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        writeln!(writer, "{line}").unwrap();
        let mut answer = String::new();
        reader.read_line(&mut answer).unwrap();
        serde_json::from_str::<Value>(&answer).unwrap()
    };
    let wrong = ask("token.auth", json!({ "token": "dpt_guess" }));
    assert_eq!(wrong["error"]["data"]["kind"], "forbidden", "{wrong}");
    let authed = ask("token.auth", json!({ "token": token }));
    assert_eq!(authed["result"]["scope"], "read", "{authed}");

    let listed = ask("task.list", json!({ "project": "p" }));
    assert_eq!(listed["result"]["tasks"][0]["id"], id.as_str(), "{listed}");
    let set = ask(
        "task.set",
        json!({ "project": "p", "id": id, "title": "new" }),
    );
    assert_eq!(set["error"]["data"]["kind"], "forbidden", "{set}");
    let stop = ask("core.stop", json!({}));
    assert_eq!(stop["error"]["data"]["kind"], "forbidden", "{stop}");
}
