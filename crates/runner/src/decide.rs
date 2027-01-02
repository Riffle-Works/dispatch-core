//! `run.decide`: anything inside a run (its host, the MCP's prompt tool,
//! Claude Code's hook) asking about a tool call, and the gate that asks a
//! person when the policy says so.

use std::path::{Path, PathBuf};

use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::connectors::disk::Places;
use crate::model::Run;
use crate::policy::{self, Call, Decision, GateKind, Stage};
use crate::runtime::Runner;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct DecideParams {
    /// The tool, as the agent names it (`Bash`, `Write`, `codex.fileChange`).
    tool: String,
    /// Its input, as the agent sent it.
    #[serde(default)]
    input: Value,
    /// `hook` (before every call: only the floor and the worktree) or
    /// `approval` (the agent asked).
    stage: String,
    /// A gate this call is waiting on: the decision once it is answered.
    gate: Option<String>,
    /// The session's scratchpad folder, as Claude Code told its hook
    /// (`scratchpad_dir`): a write inside it needs no one's yes.
    scratchpad: Option<String>,
    /// The folder the agent's shell is in, as Claude Code told its hook:
    /// what a command's relative paths are read from.
    cwd: Option<String>,
    /// The agent's own id for the call (`tool_use_id`). The folder a hook
    /// names with it is remembered for the same call's approval.
    call: Option<String>,
}

/// A decision on one tool call.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Decided {
    /// `allow`, `deny`, `pass` (no opinion) or `wait` (a person is asked:
    /// call again with `gate` once `gate.get` shows an answer).
    pub decision: String,
    pub reason: Option<String>,
    pub gate: Option<String>,
}

/// A scope grant (a write outside the worktree a person allowed) settles
/// where a call may write, not whether the tool may run: before the call it
/// leaves the decision to the agent's own flow.
fn granted(stage: Stage) -> Decided {
    match stage {
        Stage::Hook => decided("pass", None, None),
        Stage::Approval => decided("allow", None, None),
    }
}

fn decided(decision: &str, reason: Option<String>, gate: Option<String>) -> Decided {
    Decided {
        decision: decision.into(),
        reason,
        gate,
    }
}

/// Widen the run's claim to `paths` a person granted and remember them. A
/// board that will not take it is logged; the grant stands.
fn widen(runner: &Runner, ctx: &Ctx<'_>, run: &Run, paths: &[String]) -> Result<(), RpcError> {
    let mut writes = run.writes.clone();
    writes.extend(paths.iter().filter(|p| !run.writes.contains(p)).cloned());
    if let Err(err) = runner.op(
        ctx.kernel,
        "task.claim",
        json!({ "project": run.project, "id": run.task, "holder": run.id, "writes": writes }),
    ) {
        runner.log(
            ctx.kernel,
            &run.id,
            "approval",
            &format!("the task's claim could not grow: {}", err.message),
        )?;
    }
    runner.update(ctx.kernel, &run.id, |r| {
        r.writes = writes;
        Ok(())
    })?;
    runner.log(
        ctx.kernel,
        &run.id,
        "approval",
        &format!("may now also write {}", paths.join(", ")),
    )
}

/// The decision once the gate a call waited on is answered.
fn answered(
    runner: &Runner,
    ctx: &Ctx<'_>,
    run: &Run,
    tool: &str,
    gate: &str,
    stage: Stage,
) -> Result<Decided, RpcError> {
    let got = ctx
        .kernel
        .call(ctx.caller, "gate.get", json!({ "gate": gate }))?;
    let Some(answer) = got.get("answer").filter(|a| !a.is_null()) else {
        return Ok(decided("wait", None, Some(gate.to_owned())));
    };
    let choice = answer["choice"].as_str().unwrap_or("deny");
    let said = answer["body"].as_str().unwrap_or(choice).to_owned();
    runner.log(
        ctx.kernel,
        &run.id,
        "approval",
        &format!("{tool}: a person answered {choice}"),
    )?;
    match choice {
        "approve" => Ok(decided("allow", None, None)),
        "approve-session" => {
            runner.update(ctx.kernel, &run.id, |r| {
                if !r.approved_tools.iter().any(|t| t == tool) {
                    r.approved_tools.push(tool.to_owned());
                }
                Ok(())
            })?;
            Ok(decided("allow", None, None))
        }
        "grant" => {
            let paths: Vec<String> = got["gate"]["data"]["paths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            widen(runner, ctx, run, &paths)?;
            Ok(granted(stage))
        }
        _ => Ok(decided(
            "deny",
            Some(format!("A person denied this: {said}")),
            None,
        )),
    }
}

/// The folder a shell call runs in: as its hook says now, or as its hook
/// said before its approval.
fn folder(runner: &Runner, run: &Run, p: &DecideParams, stage: Stage) -> Option<PathBuf> {
    if !policy::runs_shell(&p.tool) {
        return None;
    }
    let call = p.call.as_deref()?;
    let mut folders = runner
        .folders
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match (stage, &p.cwd) {
        (Stage::Hook, Some(cwd)) => {
            folders.keep(&run.id, call, cwd);
            Some(PathBuf::from(cwd))
        }
        (Stage::Hook, None) => None,
        (Stage::Approval, _) => folders.take(&run.id, call),
    }
}

pub(crate) fn decide(
    runner: &Runner,
    ctx: &Ctx<'_>,
    p: &DecideParams,
) -> Result<Decided, RpcError> {
    let (run, phase) = runner.mine(ctx.kernel, ctx.caller)?;
    let stage = match p.stage.as_str() {
        "hook" => Stage::Hook,
        "approval" => Stage::Approval,
        other => {
            return Err(RpcError::invalid_params(format!(
                "`stage` is `hook` or `approval`, not `{other}`"
            )));
        }
    };
    if let Some(gate) = &p.gate {
        return answered(runner, ctx, &run, &p.tool, gate, stage);
    }
    let project = crate::start::project(runner, ctx.kernel, &run.project)?;
    let rung = crate::config::RunnerConfig::read(Path::new(&project.path))?.rung;
    // The policy resolves the worktree and each path through the
    // filesystem (`real`): either may go through a symlink (`/tmp` on macOS).
    let root = PathBuf::from(&run.worktree.path);
    let input = p.input.clone();
    let cwd = folder(runner, &run, p, stage);
    let claude_config = Places::from_env().map(|places| places.claude_dir());
    let call = Call {
        tool: &p.tool,
        input: &input,
        stage,
        phase,
        mode: run.mode,
        worktree: &root,
        scratchpad: p.scratchpad.as_deref().map(Path::new),
        cwd: cwd.as_deref(),
        claude_config: claude_config.as_deref(),
        approved: &run.approved_tools,
        rung,
    };
    let person = format!("human:{}", runner.sessions.reader.operator);
    let own = crate::own::Own {
        person: &person,
        project: &run.project,
        task: &run.task,
    };
    let decision = crate::own::decide_run(&call, &own);
    // Declared files are advisory: a write they do not cover, once it may
    // go ahead, is recorded onto the task. One a person is asked about is
    // recorded when the run's diff is known.
    if !phase.is_review() && matches!(decision, Decision::Allow | Decision::Pass) {
        let wrote = policy::written(&p.tool, &input, &root);
        crate::scope::record(runner, ctx.kernel, &run, &wrote);
    }
    match decision {
        Decision::Allow => Ok(decided("allow", None, None)),
        Decision::Pass => Ok(decided("pass", None, None)),
        Decision::Deny(why) => {
            runner.log(
                ctx.kernel,
                &run.id,
                "approval",
                &format!("{}: denied, {why}", p.tool),
            )?;
            Ok(decided("deny", Some(why), None))
        }
        Decision::Gate { kind, body, data } => {
            let ty = match kind {
                GateKind::ToolApproval => "tool-approval",
                GateKind::Scope => "scope",
            };
            let sent = ctx.kernel.call(
                ctx.caller,
                "gate.ask",
                json!({ "type": ty, "body": body, "data": data }),
            )?;
            let gate = sent["message"]["id"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            runner.log(
                ctx.kernel,
                &run.id,
                "approval",
                &format!("asked a person ({gate}): {body}"),
            )?;
            Ok(decided("wait", Some(body), Some(gate)))
        }
    }
}
