//! A Slack post through to the board, without Slack.

use std::sync::Arc;

use kernel::Kernel;
use kernel::events::EventConfig;
use kernel::methods::{Caller, Transport};
use serde_json::{Value, json};

use super::config::Config;
use super::intake::Posted;
use super::take;
use crate::homes::Homes;
use crate::methods::task::board::Board;

fn call(k: &Kernel, method: &str, params: Value) -> Value {
    k.call(Caller::new(Transport::InProcess), method, params)
        .unwrap_or_else(|e| panic!("{method}: {}", e.message))
}

#[test]
fn a_post_in_a_watched_channel_becomes_one_fenced_triage_task() {
    let dir = tempfile::tempdir().unwrap();
    let homes = Arc::new(Homes::new(dir.path().join("projects")));
    let info = kernel::CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "test".into(),
    };
    let k = Kernel::in_memory(
        info,
        crate::methods::table_with(homes.clone()),
        EventConfig::default(),
    )
    .unwrap();
    call(
        &k,
        "project.add",
        json!({ "path": dir.path(), "name": "p" }),
    );
    let board = Board {
        homes,
        links: crate::links::Links::new(dir.path()),
        sessions: sessions::Sessions::new("me".into(), sessions::STALL_AFTER),
    };
    let config = Config {
        app_token: "xapp-1".into(),
        project: "p".into(),
        channels: vec!["C1".into()],
    };
    let post = |channel: &str, ts: &str| Posted {
        channel: channel.into(),
        user: "U1".into(),
        text: "Checkout fails\nsteps: …".into(),
        ts: ts.into(),
    };
    let id = take(&k, &board, &config, &post("C1", "1.0"))
        .unwrap()
        .unwrap();
    // The same post again, or one in another channel: nothing new.
    assert_eq!(take(&k, &board, &config, &post("C1", "1.0")).unwrap(), None);
    assert_eq!(take(&k, &board, &config, &post("C9", "2.0")).unwrap(), None);

    let tasks = call(&k, "task.list", json!({ "project": "p" }));
    assert_eq!(tasks["tasks"].as_array().unwrap().len(), 1);
    let task = call(&k, "task.get", json!({ "project": "p", "id": id }));
    assert_eq!(task["fields"]["title"], "Slack message in C1");
    let body = task["fields"]["body"].as_str().unwrap();
    assert!(body.starts_with("[dispatch:outside "), "{body}");
    assert_eq!(task["fields"]["derivedFrom"], "slack:C1/1.0");

    // The gateway's own record says where it came from; a task anyone
    // writes with the same fields is not in it.
    let project = k
        .read(|conn| crate::methods::project::resolve(conn, "p"))
        .unwrap();
    let recorded = k
        .read(|conn| super::made::channel(conn, &project.id, &id))
        .unwrap();
    assert_eq!(recorded.as_deref(), Some("C1"));
    let forged = call(
        &k,
        "task.create",
        json!({ "project": "p", "title": "Slack message in C1",
                "fields": { "derivedFrom": "slack:C1/9.0" } }),
    );
    let forged = forged["task"]["id"].as_str().unwrap().to_owned();
    let none = k
        .read(|conn| super::made::channel(conn, &project.id, &forged))
        .unwrap();
    assert_eq!(none, None, "not made by the gateway");
}

#[test]
fn connect_needs_an_app_token_and_channel_ids() {
    let dir = tempfile::tempdir().unwrap();
    let homes = Arc::new(Homes::new(dir.path().join("projects")));
    let info = kernel::CoreInfo {
        name: "test".into(),
        version: "0".into(),
        session: "test".into(),
    };
    let k = Kernel::in_memory(
        info,
        crate::methods::table_with(homes),
        EventConfig::default(),
    )
    .unwrap();
    call(
        &k,
        "project.add",
        json!({ "path": dir.path(), "name": "p" }),
    );
    let caller = Caller::new(Transport::InProcess);
    for params in [
        json!({ "project": "p", "appToken": "xoxb-1", "channels": ["C1"] }),
        json!({ "project": "p", "appToken": "xapp-1", "channels": [] }),
        json!({ "project": "p", "appToken": "xapp-1", "channels": ["#general"] }),
    ] {
        assert!(k.call(caller, "slack.connect", params).is_err());
    }
}
