//! Step 8: `dispatch-core mcp`, a client of the core for hand-driven agents.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use terminals::platform::Canonical as _;

use serde_json::{Value, json};

use crate::common::{Session, wait_for};

/// One `dispatch-core mcp` process, spoken to over its stdio.
pub struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl Mcp {
    pub fn start(session: &Session, cwd: &Path, env: &[(&str, &str)], client: &str) -> Mcp {
        let mut child = session
            .command()
            .arg("mcp")
            .current_dir(cwd)
            .env_remove("DISPATCH_SESSION_TOKEN")
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut mcp = Mcp {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
            next_id: 0,
        };
        let init = mcp.request(
            "initialize",
            &json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                     "clientInfo": { "name": client, "version": "1" } }),
        );
        assert_eq!(
            init["result"]["serverInfo"]["name"], "dispatch-core",
            "{init}"
        );
        let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        writeln!(mcp.stdin.as_mut().unwrap(), "{note}").unwrap();
        mcp
    }

    pub fn request(&mut self, method: &str, params: &Value) -> Value {
        self.next_id += 1;
        let request =
            json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params });
        writeln!(self.stdin.as_mut().unwrap(), "{request}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    /// Call a tool; its whole result (content, structuredContent, isError).
    pub fn tool(&mut self, name: &str, arguments: &Value) -> Value {
        let answer = self.request(
            "tools/call",
            &json!({ "name": name, "arguments": arguments }),
        );
        answer["result"].clone()
    }

    /// Close stdin and wait for the process to leave.
    pub fn close(mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn two_mcp_processes_in_one_repo_see_each_other_in_agent_list() {
    let session = Session::new();
    let _core = session.start_foreground();
    let repo = tempfile::Builder::new().prefix("repo-").tempdir().unwrap();
    let mut one = Mcp::start(
        &session,
        repo.path(),
        &[("DISPATCH_SESSION_ID", "one")],
        "Claude Code",
    );
    let mut two = Mcp::start(
        &session,
        repo.path(),
        &[("CODEX_SESSION_ID", "two")],
        "codex",
    );

    let tools = one.request("tools/list", &json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for tool in ["whoami", "session_label", "agent_list"] {
        assert!(names.contains(&tool), "{names:?}");
    }

    let me = one.tool("whoami", &json!({}))["structuredContent"].clone();
    assert!(
        me["session"].as_str().unwrap().starts_with("claude-code-"),
        "{me}"
    );
    assert!(me["address"].as_str().unwrap().starts_with("agent:"));
    two.tool("session_label", &json!({ "label": "reviewing" }));

    let listed = one.tool("agent_list", &json!({}))["structuredContent"].clone();
    let agents = listed["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 2, "{listed}");
    let cwd = repo.path().canonical().unwrap();
    for agent in agents {
        assert_eq!(agent["online"], true);
        assert_eq!(agent["cwd"], cwd.to_str().unwrap(), "both work in the repo");
    }
    let other = agents.iter().find(|a| a["you"] == false).unwrap();
    assert!(other["name"].as_str().unwrap().starts_with("codex-"));
    assert_eq!(other["label"], "reviewing");
    let mine = agents.iter().find(|a| a["you"] == true).unwrap();
    assert_eq!(mine["name"], me["session"]);

    // Leaving ends the session; the same key gets the same session back.
    two.close();
    wait_for(|| {
        let left = session.run_json(&["session", "list"]);
        left["sessions"].as_array().unwrap().len() == 1
    });
    let mut again = Mcp::start(
        &session,
        repo.path(),
        &[("CODEX_SESSION_ID", "two")],
        "codex",
    );
    let back = again.tool("whoami", &json!({}))["structuredContent"].clone();
    assert_eq!(back["session"], other["name"]);
}

#[test]
fn a_tool_error_is_a_result_the_agent_can_read() {
    let session = Session::new();
    let _core = session.start_foreground();
    let repo = tempfile::tempdir().unwrap();
    let mut mcp = Mcp::start(&session, repo.path(), &[], "agent");
    let bad = mcp.tool("session_label", &json!({ "label": "" }));
    assert_eq!(bad["isError"], true);
    let missing = mcp.tool("no_such_tool", &json!({}));
    assert_eq!(missing["isError"], true);
}

#[test]
fn an_agents_tools_keep_working_after_the_core_restarts() {
    // The MCP held the one connection it opened at `initialize`; once the
    // core restarted (an update, a crash) every tool answered "lost the
    // core: Broken pipe" for the rest of the agent's life.
    let session = Session::new();
    let repo = tempfile::Builder::new().prefix("repo-").tempdir().unwrap();
    let mut mcp = Mcp::start(
        &session,
        repo.path(),
        &[("DISPATCH_SESSION_ID", "restarts")],
        "Claude Code",
    );
    let before = mcp.tool("whoami", &json!({}));
    assert_ne!(before["isError"], true, "{before}");
    assert!(session.run(&["core", "stop"]).status.success());
    let after = mcp.tool("whoami", &json!({}));
    assert_ne!(after["isError"], true, "{after}");
    assert_eq!(
        after["structuredContent"]["address"], before["structuredContent"]["address"],
        "the same session, reached again"
    );
}
