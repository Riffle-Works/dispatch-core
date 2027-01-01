//! Connectors: the MCP servers listed from a scratch home's agent config,
//! chosen per project, and exactly those (with Dispatch's own) given to a
//! run's agent.

use std::path::Path;

use serde_json::{Value, json};

use super::Repo;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A project whose core reads agent config from `home` alone.
fn repo(home: &Path) -> Repo {
    write(
        &home.join(".claude.json"),
        r#"{ "mcpServers": {
               "gh": { "type": "stdio", "command": "gh-mcp", "env": { "GH_TOKEN": "s3cret" } },
               "dispatch": { "command": "someone-elses" } },
             "claudeAiMcpEverConnected": ["claude.ai Gmail"] }"#,
    );
    write(
        &home.join(".codex/config.toml"),
        "[mcp_servers.repl]\ncommand = \"node\"\n\n[mcp_servers.repl.env]\nKEY = \"s3cret\"\n",
    );
    let home = home.to_str().unwrap();
    Repo::with_env(
        "",
        &[
            ("HOME", home),
            ("USERPROFILE", home),
            ("CLAUDE_CONFIG_DIR", ""),
            ("CODEX_HOME", ""),
        ],
    )
}

fn by<'a>(list: &'a Value, name: &str) -> &'a Value {
    list["connectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {list}"))
}

#[test]
fn connectors_are_listed_without_secrets_and_chosen_per_project() {
    let home = tempfile::tempdir().unwrap();
    let repo = repo(home.path());
    let list = repo.call("connector.list", &json!({ "project": "p" }));
    assert!(!list.to_string().contains("s3cret"), "{list}");
    assert!(!list.to_string().contains("someone-elses"), "{list}");
    let gh = by(&list, "gh");
    assert_eq!(gh["source"], "user");
    assert_eq!(gh["transport"], "stdio");
    assert_eq!(gh["runAgents"], json!(["claude"]), "as runs had it: {gh}");
    assert_eq!(gh["gets"], json!(["runs"]));
    assert_eq!(by(&list, "repl")["runAgents"], json!(["codex"]));
    assert_eq!(by(&list, "claude.ai Gmail")["available"], false);

    let set = repo.call(
        "connector.set",
        &json!({ "project": "p", "name": "gh", "runs": false, "overseer": true }),
    );
    assert_eq!(set["gets"], json!(["overseer"]));
    assert_eq!(set["chosen"], true);
    let list = repo.call("connector.list", &json!({ "project": "p" }));
    assert_eq!(by(&list, "gh")["gets"], json!(["overseer"]));

    let missing = repo.refused(
        "connector.set",
        &json!({ "project": "p", "name": "nope", "runs": true }),
    );
    assert!(missing.contains("no MCP server `nope`"), "{missing}");
    let account = repo.refused(
        "connector.set",
        &json!({ "project": "p", "name": "claude.ai Gmail", "runs": true }),
    );
    assert!(account.contains("cannot pass"), "{account}");
}

#[test]
fn a_claude_run_gets_dispatch_and_exactly_the_chosen_servers() {
    let home = tempfile::tempdir().unwrap();
    let repo = repo(home.path());
    repo.call(
        "connector.set",
        &json!({ "project": "p", "name": "repl", "runs": true }),
    );
    let record = home.path().join("started.json");
    let task = repo.task("Look around", &["src/**"]);
    let id = repo.start(
        &task,
        "claude",
        &json!({ "work": [{ "say": "done" }], "record": record }),
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_run(&id, |r| r["state"] != "starting" && r["state"] != "working");
    let started: Value = serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
    let argv: Vec<&str> = started["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(argv.contains(&"--strict-mcp-config"), "{argv:?}");
    assert!(
        !argv.iter().any(|a| a.contains("s3cret")),
        "secrets go in a file, not the argv: {argv:?}"
    );
    let mut names: Vec<String> = started["mcpConfigs"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| c["mcpServers"].as_object().unwrap().keys().cloned())
        .collect();
    names.sort();
    assert_eq!(names, ["dispatch", "gh", "repl"], "{started}");
    let servers = &started["mcpConfigs"][1]["mcpServers"];
    assert_eq!(servers["gh"]["env"]["GH_TOKEN"], "s3cret");
    assert_eq!(
        servers["repl"]["command"], "node",
        "Codex's, in Claude's shape"
    );
    assert_eq!(servers["repl"]["type"], "stdio");
}

#[test]
fn a_codex_run_turns_its_own_servers_on_or_off_as_chosen() {
    let home = tempfile::tempdir().unwrap();
    let repo = repo(home.path());
    repo.call(
        "connector.set",
        &json!({ "project": "p", "name": "repl", "runs": false }),
    );
    let record = home.path().join("started.json");
    let task = repo.task("Look around", &["src/**"]);
    let id = repo.start(
        &task,
        "codex",
        &json!({ "work": [{ "say": "done" }], "record": record }),
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_run(&id, |r| r["state"] != "starting" && r["state"] != "working");
    let config: Value = serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
    let servers = &config["mcp_servers"];
    assert_eq!(servers["repl"], json!({ "enabled": false }), "{config}");
    assert!(servers["dispatch"]["command"].is_string(), "{config}");
    assert!(
        servers.get("gh").is_none(),
        "a Claude server stays Claude's until chosen: {config}"
    );
}
