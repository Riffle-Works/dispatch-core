//! Tools for an agent working a task: the board, its run, evidence, and the
//! permission prompt Claude Code calls (`approve`).
//!
//! Inside a run, `project` and the task's `id` may be left out: they are
//! the run's own.

use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::brief;
use super::tools::{Tool, briefed, method_tool, object};
use crate::client::Client;
use crate::paths::Paths;
use crate::run::link::{Link, Told, Verdict, decide};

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
        reads: false,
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
            let told = Told {
                call: input["tool_use_id"].as_str(),
                ..Told::default()
            };
            let verdict = decide(&mut link, tool, &input["input"], "approval", told, |_| {})?;
            let answer = match verdict {
                Verdict::Allow(input) => runner::claude::prompt_answer(true, "", input.as_ref()),
                Verdict::Deny(why) => runner::claude::prompt_answer(false, &why, None),
                Verdict::Pass => {
                    runner::claude::prompt_answer(false, "Dispatch made no decision", None)
                }
            };
            Ok(Value::from(answer.to_string()))
        }),
        plain: true,
        reads: false,
    }
}

/// `task.list` with what choosing a task needs, unless `full` is asked for.
fn task_list() -> Tool {
    let mut tool = task_tool("task_list", "task.list", false);
    tool.description.push_str(
        "\n\nAll `count` tasks of `project` are here, each with what choosing one needs: its title, \
         status, assignee, blockers (`blockedBy`, `blocks`), declared `writes` (only their \
         number, `writesCount`, once it is finished) and other set fields. Unsaid, `kind` is `task`, `priority` and `assignee` `none`. A short list has \
         each description whole (`body`), a long one how it starts (`about`): judge a task \
         by its whole description, from `task_get`, which has its records and `revs` too. To \
         find a task that may go by another title, pass `text`; `searched` says how many \
         tasks it looked through.",
    );
    tool.input_schema["properties"]["full"] = json!({ "type": "boolean",
        "description": "Every field of every task, descriptions included. Long: narrow the list first." });
    tool.input_schema["properties"]["text"] = json!({ "type": "string",
        "description": "Only tasks with every one of these words in their key, title or \
                        description. A few telling words find more than a sentence." });
    let whole = tool.call;
    tool.call = Box::new(move |client, mut input| {
        let mut take = |name| {
            let given = input.as_object_mut().and_then(|o| o.remove(name));
            given.unwrap_or_default()
        };
        // The core knows neither, so what it would refuse is refused here.
        let full = match take("full") {
            Value::Null => false,
            Value::Bool(full) => full,
            _ => return Err(RpcError::invalid_params("`full` is true or false")),
        };
        let text = match take("text") {
            Value::Null => None,
            Value::String(text) => Some(text),
            _ => return Err(RpcError::invalid_params("`text` is a string")),
        };
        let mut answer = whole(client, input)?;
        if let Some(text) = text {
            answer = brief::matching(answer, &text);
        }
        Ok(if full { answer } else { brief::tasks(answer) })
    });
    tool
}

/// `run.outcome`, with the rest of the run that `run_list` leaves out.
fn run_outcome() -> Tool {
    let mut tool = method_tool("run_outcome", "run.outcome");
    tool.description
        .push_str("\n\n`more` holds the rest of the run, its security findings whole.");
    let ask = tool.call;
    tool.call = Box::new(move |client, input| {
        let answer = ask(client, input)?;
        // The outcome stands without it.
        let run = client.call("run.get", &json!({ "run": answer["run"] }));
        Ok(brief::outcome(answer, &run.unwrap_or_default()))
    });
    tool
}

pub fn all() -> Vec<Tool> {
    vec![
        task_tool("task_get", "task.get", true),
        task_list(),
        task_tool("task_next", "task.next", false),
        task_tool("task_comment", "task.comment", true),
        task_tool("task_set", "task.set", true),
        task_tool("task_claim", "task.claim", true),
        task_tool("task_release", "task.release", true),
        briefed(
            method_tool("run_list", "run.list"),
            "All `count` runs are here, each with its task, state, branch, the files it \
             `writes`, what it waits on, which checks passed or failed, its pull request and \
             the titles of its security findings. `run_outcome` has the rest: what a failed \
             check printed, the findings whole, the agent's summary, its worktree and cost.",
            brief::runs,
        ),
        run_outcome(),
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
        Tool {
            input_schema: object(
                &json!({
                    "done": { "type": "boolean",
                              "description": "True only when the task is finished, committed and checked." },
                    "left": { "type": "string",
                              "description": "When not done: what is left, and any job you wait on." },
                }),
                &["done"],
            ),
            ..record(
                "record_done",
                "status",
                "Say whether you are done: the last step of every turn of a run, after your last \
                 commit. Until you say `done: true`, the run is not ready and nothing opens or \
                 merges. With a `slot run` or background command of yours still going, say \
                 `done: false` and end your turn: you are resumed with how it came out.",
                &json!({}),
            )
        },
        approve(),
    ]
}
