//! The methods a run's own session calls: its host reading its spec and
//! reporting, and anything inside the run (the host, the MCP's prompt tool,
//! the hook) asking for a decision on a tool call.

use std::collections::BTreeMap;
use std::sync::Arc;

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::decide::{DecideParams, decide};
use crate::model::{self, Adapter, Caps, Mode, Phase, Run, Step, Usage, advance};
use crate::runtime::Runner;
use crate::store;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// What a run's host needs to start its phase.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct HostSpec {
    run: Run,
    phase: Phase,
    adapter: Adapter,
    mode: Mode,
    program: String,
    /// One-shot argv, `{prompt}` where the prompt goes.
    template: Vec<String>,
    prompt: String,
    env: BTreeMap<String, String>,
    /// The agent session to pick up, for a fix round.
    resume: Option<String>,
    /// What is left of the run's caps for this phase. Information only:
    /// no agent is started with a limit from it.
    caps: Caps,
    /// The MCP servers the agent gets besides Dispatch's own, by name, in
    /// its own config's shape (`connector.list` shows which). For Codex,
    /// each server its config defines is named, `{"enabled": false}` when
    /// off. Holds their secrets: only the run's own session reads it.
    mcp_servers: BTreeMap<String, Value>,
    /// The model this phase runs on, when it is not the run's own.
    model: Option<String>,
    /// How hard the agent thinks this phase, when not its usual.
    effort: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EntryIn {
    /// The host's own name for the entry; sending one twice adds it once.
    key: String,
    kind: String,
    text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ReportParams {
    #[serde(default)]
    entries: Vec<EntryIn>,
    /// The agent's own session or thread id.
    agent_session: Option<String>,
    /// This phase's totals so far, as the agent reported them.
    cost_usd: Option<f64>,
    turns: Option<u32>,
    /// How large the agent's context is: its latest model call's input.
    tokens: Option<u64>,
    /// The agent's process id, once it started: a core that starts again
    /// stops it before resuming the agent, so no two run.
    agent_pid: Option<u32>,
    /// The host's own process id, sent with `agentPid`: the agent's parent
    /// while the host lives.
    host_pid: Option<u32>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ReportResult {
    /// Set when the run must stop now, saying why. A cap never sets it:
    /// reaching one posts a notice and the run keeps going.
    stop: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FinishParams {
    /// Whether the agent finished its turn cleanly.
    ok: bool,
    /// Its final message.
    result: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RecordParams {
    /// `evidence` (a command and what it showed), `mutation` (a guard
    /// reverted, and how many tests then failed), `report` (`text`: the
    /// answer a task asked for, which finishes a run that changed no file) or
    /// `status` (`done`, and when it is not, what is `left`: until the agent
    /// says it is done, its run is not ready and nothing merges).
    kind: String,
    entry: Value,
}

fn remaining(caps: Caps, spent: Usage) -> Caps {
    Caps {
        max_usd: caps.max_usd.map(|m| (m - spent.cost_usd).max(0.0)),
        max_turns: caps.max_turns.map(|m| m.saturating_sub(spent.turns)),
    }
}

fn hello(runner: &Runner, ctx: &Ctx<'_>) -> Result<HostSpec, RpcError> {
    let (run, phase) = runner.mine(ctx.kernel, ctx.caller)?;
    let spec = ctx.kernel.read(|c| store::spec(c, &run.id))?;
    let prompt = if phase == Phase::Work {
        spec.prompt
    } else {
        spec.current
    };
    // A review is its own conversation; work and fix rounds are one.
    let (resume, spent) = match phase {
        Phase::Fix | Phase::Answer | Phase::Browse => {
            (run.agent_session.clone(), run.usage.reviews)
        }
        Phase::Work => (None, run.usage.reviews),
        Phase::Review | Phase::Security => (None, run.usage.work),
    };
    // The security pass runs on its own model and effort; every other
    // phase on the run's.
    let (model, effort) = match (&run.security, phase) {
        (Some(s), Phase::Security) => (s.model.clone(), Some(s.effort.clone())),
        _ => (None, None),
    };
    let (mcp_servers, problems) = crate::connectors::grant_for_run(runner, ctx.kernel, &run)?;
    for problem in problems {
        runner.log(
            ctx.kernel,
            &run.id,
            "system",
            &format!("MCP servers: {problem}"),
        )?;
    }
    Ok(HostSpec {
        mcp_servers,
        caps: remaining(run.caps, spent),
        phase,
        adapter: run.adapter,
        mode: run.mode,
        program: spec.program,
        template: spec.template,
        prompt,
        env: spec.env,
        resume,
        model,
        effort,
        run,
    })
}

fn report(runner: &Runner, ctx: &Ctx<'_>, p: ReportParams) -> Result<ReportResult, RpcError> {
    let (run, phase) = runner.mine(ctx.kernel, ctx.caller)?;
    // Recorded as the core hears of the spawn: a core that starts again
    // stops only a process proven to be this one.
    let spawn = p.agent_pid.map(|pid| crate::left::Spawned {
        pid,
        parent: p.host_pid,
        at_ms: Some(kernel::now_ms()),
        boot_s: terminals::platform::boot_s(),
    });
    let notices = ctx.kernel.write(|w| {
        for e in &p.entries {
            runner.log_in(w, &run.id, Some(&e.key), &e.kind, &e.text, Some(phase))?;
        }
        let worked = p.entries.iter().any(|e| e.kind != "system");
        if !phase.is_review() {
            crate::recover::reported_in(w, &run.id, spawn.as_ref(), worked)?;
        }
        let mut run = store::find(w.conn(), &run.id)?;
        let before = run.clone();
        // The agent's pid alone says it was spawned, not that it started.
        if run.state == model::RunState::Starting && (worked || p.agent_pid.is_none()) {
            crate::stall::started(&mut run);
            runner.log_in(w, &run.id, None, "system", "the agent started", Some(phase))?;
        }
        let slot = match phase {
            Phase::Review | Phase::Security => &mut run.usage.review,
            Phase::Work | Phase::Fix | Phase::Answer | Phase::Browse => &mut run.usage.work,
        };
        if let Some(v) = p.cost_usd {
            slot.cost_usd = v;
        }
        if let Some(v) = p.turns {
            slot.turns = v;
        }
        if let Some(v) = p.tokens {
            slot.tokens = v;
        }
        if !phase.is_review()
            && let Some(id) = p.agent_session
        {
            run.agent_session = Some(id);
        }
        let total = run.usage.total();
        run.cost_usd = total.cost_usd;
        run.turns = total.turns;
        run.tokens = total.tokens;
        // A cap warns once, keyed in the run's log, and stops nothing.
        let mut notices = Vec::new();
        for (key, why) in model::reached(total, run.caps) {
            if store::has_entry(w.conn(), &run.id, key)? {
                continue;
            }
            let text = format!("{why}; it keeps going");
            runner.log_in(w, &run.id, Some(key), "system", &text, Some(phase))?;
            notices.push(text);
        }
        let now = kernel::now_ms();
        if crate::news::worth_sending(&before, &run, now) {
            run.updated_at_ms = now;
            store::save(w.conn(), &run)?;
            w.emit("run.changed", &crate::runtime::RunEvent { run })?;
        }
        Ok(notices)
    })?;
    for why in notices {
        let _ = runner.op(
            ctx.kernel,
            "task.comment",
            json!({ "project": run.project, "id": run.task,
                    "text": format!("Run {} {why}.", run.id) }),
        );
    }
    Ok(ReportResult { stop: None })
}

/// A reviewer's turn ended: what the run does next.
fn reviewed(r: &mut Run, phase: Phase, p: &FinishParams) {
    r.usage.close_review();
    if phase == Phase::Security {
        // It never blocks: one that did not finish is recorded as
        // failed, and judging it moves the run on.
        if !p.ok
            && let Some(s) = &mut r.security
        {
            let said = p.error.as_deref().unwrap_or("no reason given");
            let why =
                crate::protocol::signed_out(r.adapter, said).unwrap_or_else(|| said.to_owned());
            s.status = crate::security::Status::Failed;
            s.error = Some(format!("it did not finish: {why}"));
        }
        r.pending = Some(model::Action::JudgeSecurity);
    } else if p.ok {
        r.pending = Some(model::Action::Judge);
    } else {
        // A review that did not finish never blocks, gate or not: it says
        // so in the pull request and the run goes on.
        let said = p.error.as_deref().unwrap_or("no reason given");
        let why = crate::protocol::signed_out(r.adapter, said).unwrap_or_else(|| said.to_owned());
        r.verdict = Some(format!(
            "A reviewer agent ({}) started but did not finish: {}.",
            r.agent,
            crate::text::inline(&why)
        ));
        // Those of an earlier round are not this head's.
        r.findings = Vec::new();
        r.review_asked = false;
        r.pending = Some(model::Action::Open);
    }
}

fn finish(runner: &Runner, ctx: &Ctx<'_>, p: &FinishParams) -> Result<Run, RpcError> {
    let (run, phase) = runner.mine(ctx.kernel, ctx.caller)?;
    if let Some(text) = &p.result {
        let key = format!("result-{}", run.session.as_deref().unwrap_or(""));
        ctx.kernel
            .write(|w| runner.log_in(w, &run.id, Some(&key), "result", text, Some(phase)))?;
    }
    // A turn that ended on a question to its person waits for the answer.
    let asked = if p.ok && !phase.is_review() {
        ctx.kernel
            .read(|c| match runner.sessions.caller(c, ctx.caller)? {
                Some(me) => crate::asked::open_from(c, &me.address),
                None => Ok(Vec::new()),
            })?
    } else {
        Vec::new()
    };
    // A turn that ended well is not the end of the work: that is for the
    // agent to say, with no job of its left running.
    let ended =
        if p.ok && asked.is_empty() && matches!(phase, Phase::Work | Phase::Fix | Phase::Answer) {
            Some(crate::turn_end::ended(runner, ctx.kernel, &run)?)
        } else {
            None
        };
    let now = kernel::now_ms();
    let retry_at_reset = !p.ok && crate::retry::at_reset_wanted(ctx.kernel, &run.id)?;
    let restarted = !phase.is_review() && crate::recover::take_restarted(ctx.kernel, &run.id)?;
    let (run, said) = runner.update(ctx.kernel, &run.id, |r| {
        r.phase = None;
        if r.state.is_over() {
            return Ok(None);
        }
        if phase.is_review() {
            reviewed(r, phase, p);
            return Ok(None);
        }
        // An agent that finished without a word still started.
        crate::stall::started(r);
        if let Some((completion, next)) = ended
            && let Some(said) = crate::turn_end::apply(r, completion, &next)
        {
            return Ok(Some(said));
        }
        let step = if asked.is_empty() {
            Step::AgentDone {
                ok: p.ok,
                reason: p.error.clone(),
            }
        } else {
            Step::Asked {
                questions: asked.clone(),
            }
        };
        let (state, action) = advance(r, &step);
        r.state = state;
        if state == model::RunState::Failed {
            let said = p.error.clone().unwrap_or_else(|| "the agent failed".into());
            let offsets = |zone: Option<&str>| runner.utc_offset(zone);
            let (failure, reason) =
                crate::limit::failed(r.adapter, &said, now, &offsets, retry_at_reset);
            r.failure = Some(failure);
            r.reason = Some(reason);
        }
        if state == model::RunState::Waiting {
            r.reason = Some(format!(
                "waiting for its person to answer {}",
                asked.join(", ")
            ));
            r.asked.clone_from(&asked);
        }
        r.pending = (action != model::Action::Nothing).then_some(action);
        // A resumed session that failed before its agent did anything.
        crate::recover::not_resumed(r, restarted, p.error.as_deref());
        Ok(None)
    })?;
    if let Some(said) = said {
        runner.log(ctx.kernel, &run.id, "system", &said)?;
    }
    if run.state == model::RunState::Waiting {
        runner.log(
            ctx.kernel,
            &run.id,
            "system",
            &format!(
                "{}; the answer resumes the agent",
                run.reason.as_deref().unwrap_or("waiting")
            ),
        )?;
    }
    runner.poke();
    Ok(run)
}

fn record(runner: &Runner, ctx: &Ctx<'_>, p: &RecordParams) -> Result<Value, RpcError> {
    if !matches!(
        p.kind.as_str(),
        "evidence" | "mutation" | "report" | "status"
    ) {
        return Err(RpcError::invalid_params(
            "`kind` is `evidence`, `mutation`, `report` or `status`",
        ));
    }
    let (run, phase) = runner.mine(ctx.kernel, ctx.caller)?;
    if p.kind == "report" {
        let text = crate::reported::text(&p.entry, phase)?;
        return crate::reported::record(runner, ctx, &run, phase, text);
    }
    if p.kind == "status" {
        return crate::turn_end::record(runner, ctx, &run, phase, &p.entry);
    }
    let entry = json!({ "type": p.kind, "run": run.id, "detail": p.entry });
    ctx.kernel.call(
        ctx.caller,
        "task.append",
        json!({ "project": run.project, "id": run.task, "kind": "evidence", "entry": entry }),
    )
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method(
            "run.hello",
            "What a run's host starts: its phase, agent, prompt and caps.\n\n\
             Called by the run's own session.",
            move |ctx, _: NoParams| hello(&r, ctx),
        )
        .access(Access::Session),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.report",
            "Report a run's log entries and what its agent has used.\n\n\
             Called by the run's own session. Answers `stop` when a cap is reached.",
            move |ctx, p: ReportParams| report(&r, ctx, p),
        )
        .access(Access::Session),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.finish",
            "Say the run's current agent phase is over.\n\nCalled by the run's own session.",
            move |ctx, p: FinishParams| finish(&r, ctx, &p),
        )
        .access(Access::Session),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.decide",
            "Decide a tool call the run's agent wants to make.\n\n\
             Allows, denies, has no opinion, or asks a person through a gate and answers \
             `wait`; call again with the gate once it is answered.",
            move |ctx, p: DecideParams| decide(&r, ctx, &p),
        )
        .access(Access::Session),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.record",
            "Record verification evidence, or the report a task asked for, on the run's task; \
             or whether the agent is done.",
            move |ctx, p: RecordParams| record(&r, ctx, &p),
        )
        .access(Access::Session),
    );
}
