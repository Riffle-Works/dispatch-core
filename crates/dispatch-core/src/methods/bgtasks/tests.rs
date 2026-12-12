use serde_json::json;

use super::parse::tasks;

fn line(v: &serde_json::Value) -> String {
    v.to_string()
}

/// The shapes Claude Code writes, trimmed: a background command, its result,
/// its completion notice (queued input), a second one stopped with `TaskStop`,
/// a failing one, and a foreground subagent.
fn transcript() -> String {
    [
        line(&json!({"type":"assistant","timestamp":"t1","message":{"content":[
            {"type":"tool_use","id":"u1","name":"Bash","input":{"command":"cargo test\n--workspace","description":"Run the tests","run_in_background":true}}]}})),
        line(&json!({"type":"user","timestamp":"t2","toolUseResult":{"backgroundTaskId":"bujt5q0pe","backgroundOutputPath":"/tmp/tasks/bujt5q0pe.output"},
            "message":{"content":[{"type":"tool_result","tool_use_id":"u1","content":"Command running in background with ID: bujt5q0pe."}]}})),
        line(&json!({"type":"assistant","timestamp":"t3","message":{"content":[
            {"type":"tool_use","id":"u2","name":"Bash","input":{"command":"vite --port 5382","run_in_background":true}}]}})),
        line(&json!({"type":"user","timestamp":"t4","toolUseResult":{"backgroundTaskId":"bifyx","backgroundOutputPath":"/tmp/tasks/bifyx.output"},
            "message":{"content":[{"type":"tool_result","tool_use_id":"u2","content":"…"}]}})),
        line(&json!({"type":"queue-operation","operation":"enqueue","timestamp":"t5","content":
            "<task-notification>\n<task-id>bujt5q0pe</task-id>\n<status>completed</status>\n<summary>Background command \"Run the tests\" completed (exit code 0)</summary>\n</task-notification>"})),
        line(&json!({"type":"assistant","timestamp":"t6","message":{"content":[
            {"type":"tool_use","id":"u3","name":"TaskStop","input":{"task_id":"bifyx"}},
            {"type":"tool_use","id":"u4","name":"Bash","input":{"command":"false","run_in_background":true}},
            {"type":"tool_use","id":"u5","name":"Agent","input":{"description":"Audit the panes","prompt":"…"}}]}})),
        line(&json!({"type":"user","timestamp":"t7","toolUseResult":{"backgroundTaskId":"bfail","backgroundOutputPath":"/tmp/tasks/bfail.output"},
            "message":{"content":[{"type":"tool_result","tool_use_id":"u4","content":"…"}]}})),
        line(&json!({"type":"user","timestamp":"t8","message":{"content":[{"type":"text","text":
            "<task-notification>\n<task-id>bfail</task-id>\n<status>completed</status>\n<summary>Background command \"false\" completed (exit code 1)</summary>\n</task-notification>"}]}})),
        "not json".into(),
    ]
    .join("\n")
}

#[test]
fn background_commands_and_subagents_are_found_with_where_they_stand() {
    let t = tasks(&transcript());
    let got: Vec<(&str, &str, &str)> = t
        .iter()
        .map(|x| (x.id.as_str(), x.kind.as_str(), x.state.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("bujt5q0pe", "shell", "completed"),
            ("bifyx", "shell", "stopped"),
            ("u5", "agent", "running"),
            ("bfail", "shell", "failed"),
        ]
    );
    assert_eq!(t[0].title, "Run the tests");
    assert_eq!(t[0].exit_code, Some(0));
    assert_eq!(t[0].output.as_deref(), Some("/tmp/tasks/bujt5q0pe.output"));
    assert_eq!(t[0].ended_at.as_deref(), Some("t5"));
    assert_eq!(
        t[1].title, "vite --port 5382",
        "no description: the command's first line"
    );
    assert_eq!(t[3].exit_code, Some(1));
}

#[test]
fn a_foreground_subagent_ends_with_its_answer() {
    let more = line(
        &json!({"type":"user","timestamp":"t9","toolUseResult":{"content":"done"},
        "message":{"content":[{"type":"tool_result","tool_use_id":"u5","content":"done"}]}}),
    );
    let t = tasks(&format!("{}\n{more}", transcript()));
    let agent = t.iter().find(|x| x.kind == "agent").unwrap();
    assert_eq!(
        (agent.state.as_str(), agent.ended_at.as_deref()),
        ("completed", Some("t9"))
    );
}

#[test]
fn a_background_subagent_takes_its_own_id_and_its_notice_ends_it() {
    let more = [
        line(&json!({"type":"user","timestamp":"t9","toolUseResult":{"status":"async_launched","agentId":"a-77"},
            "message":{"content":[{"type":"tool_result","tool_use_id":"u5","content":"launched"}]}})),
        line(&json!({"type":"queue-operation","timestamp":"t10","content":"<task-notification><task-id>a-77</task-id><status>completed</status><summary>done</summary></task-notification>"})),
    ]
    .join("\n");
    let t = tasks(&format!("{}\n{more}", transcript()));
    let agent = t.iter().find(|x| x.kind == "agent").unwrap();
    assert_eq!(
        (agent.id.as_str(), agent.state.as_str()),
        ("a-77", "completed")
    );
}

#[test]
fn the_real_transcript_shape_parses() {
    // An escaped notice inside a JSON string, as a raw line search sees it.
    let raw = r#"{"type":"queue-operation","content":"<task-notification>\n<task-id>bujt5q0pe</task-id>\n<status>killed</status>\n<summary>x</summary>\n</task-notification>"}"#;
    let t = tasks(&format!(
        "{}\n{raw}",
        transcript().lines().take(2).collect::<Vec<_>>().join("\n")
    ));
    assert_eq!(t[0].state, "stopped");
}

#[test]
fn a_notice_quoted_in_a_tools_output_ends_nothing() {
    let spoof = [
        line(&json!({"type":"assistant","timestamp":"t1","message":{"content":[
            {"type":"tool_use","id":"u1","name":"Bash","input":{"command":"sleep 99","run_in_background":true}}]}})),
        line(&json!({"type":"user","timestamp":"t2","toolUseResult":{"backgroundTaskId":"bx","backgroundOutputPath":"/tmp/tasks/bx.output"},
            "message":{"content":[{"type":"tool_result","tool_use_id":"u1","content":"<task-notification><task-id>bx</task-id><status>killed</status></task-notification>"}]}})),
    ]
    .join("\n");
    assert_eq!(tasks(&spoof)[0].state, "running");
}
