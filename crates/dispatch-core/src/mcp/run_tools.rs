//! Tools for an agent working a task: the board, its run, evidence, and the
//! permission prompt Claude Code calls (`approve`).
//!
//! Inside a run, `project` and the task's `id` may be left out: they are
//! the run's own.

use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::tools::{Tool, method_tool, object};
use crate::client::Client;
use crate::paths::Paths;
use crate::run::link::{Link, Verdict, decide};

/// Fill `project` (and, with `id`, the task) from the caller's run, or the
/// project from the working directory outside one.
fn fill(client: &mut Client, mut input: Value, id: bool) -> Result<Value, RpcError> {
    let missing = input.get("project").is_none() || (id && input.get("id").is_none());
    if !missing {
        return Ok(input);
    }
    let map = input
        .as_object_mut()
        .ok_or_else(|| RpcError::invalid_params("arguments are an object"))?;
    if let Ok(hello) = client.call("run.hello", &json!({})) {
        map.entry("project")
            .or_insert(hello["run"]["project"].clone());
        if id {
            map.entry("id").or_insert(hello["run"]["task"].clone());
        }
    } else {
        let cwd = std::env::current_dir()
            .map_err(|err| RpcError::internal(format!("read the working directory: {err}")))?;
        map.entry("project")
            .or_insert(Value::from(cwd.to_string_lossy().into_owned()));
    }
    Ok(input)
}

/// A task method whose project (and task) a run fills in.
pub(super) fn task_tool(name: &'static str, method: &'static str, id: bool) -> Tool {
    let mut tool = method_tool(name, method);
    if let Some(req) = tool.input_schema["required"].as_array_mut() {
        req.retain(|r| r != "project" && !(id && r == "id"));
    }
    tool.call = Box::new(move |client, input| {
        let input = fill(client, input, id)?;
        client.call(method, &input)
    });
    tool
}

fn record(name: &'static str, kind: &'static str, about: &str, properties: &Value) -> Tool {
    Tool {
        name,
        description: about.to_owned(),
        input_schema: object(properties, &[]),
        call: Box::new(move |client, input| {
            client.call("run.record", &json!({ "kind": kind, "entry": input }))
        }),
        plain: false,
    }
}

/// Claude Code's permission prompt tool: decide the call, waiting for a
/// person when one is asked, and answer `{"behavior": …}`.
fn approve() -> Tool {
    Tool {
        name: "approve",
        description: "Dispatch's permission prompt for a run's agent. Claude Code calls it \
                      (`--permission-prompt-tool`); it waits while a person decides."
            .into(),
        input_schema: object(
            &json!({
                "tool_name": { "type": "string" },
                "input": { "type": "object" },
                "tool_use_id": { "type": "string" },
            }),
            &["tool_name"],
        ),
        call: Box::new(|_, input| {
            let tool = input["tool_name"].as_str().unwrap_or_default();
            let mut link = Link::new(Paths::from_env()?);
            let verdict = decide(&mut link, tool, &input["input"], "approval", None, |_| {})?;
            let answer = match verdict {
                Verdict::Allow => runner::claude::prompt_answer(true, ""),
                Verdict::Deny(why) => runner::claude::prompt_answer(false, &why),
                Verdict::Pass => runner::claude::prompt_answer(false, "Dispatch made no decision"),
            };
            Ok(Value::from(answer.to_string()))
        }),
        plain: true,
    }
}

pub fn all() -> Vec<Tool> {
    vec![
        task_tool("task_get", "task.get", true),
        task_tool("task_list", "task.list", false),
        task_tool("task_next", "task.next", false),
        task_tool("task_comment", "task.comment", true),
        task_tool("task_set", "task.set", true),
        task_tool("task_claim", "task.claim", true),
        task_tool("task_release", "task.release", true),
        method_tool("run_list", "run.list"),
        method_tool("run_outcome", "run.outcome"),
        task_tool("task_request", "overseer.requestTask", false),
        record(
            "record_evidence",
            "evidence",
            "Record a verification command you ran and what it showed, on your task.",
            &json!({
                "command": { "type": "string" },
                "exitCode": { "type": "integer" },
                "summary": { "type": "string" },
            }),
        ),
        record(
            "record_mutation",
            "mutation",
            "Record a mutation test: the guard you reverted, and how many tests then failed.",
            &json!({
                "guard": { "type": "string" },
                "file": { "type": "string" },
                "failed": { "type": "integer" },
            }),
        ),
        Tool {
            input_schema: object(
                &json!({
                    "text": { "type": "string",
                              "description": "The whole answer, as its reader needs it." },
                }),
                &["text"],
            ),
            ..record(
                "record_report",
                "report",
                "Finish a task that asked for an answer, not a change: record what you found, \
                 in full, as this run's result. A run that changes no file and records no report \
                 is marked failed.",
                &json!({}),
            )
        },
        approve(),
    ]
}
