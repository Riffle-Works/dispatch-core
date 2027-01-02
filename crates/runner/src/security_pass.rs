//! The pipeline's side of the security pass (`security`): start its
//! reviewer on the run's head, then read what it found onto the run, the
//! task and the `run.security` event, and go on. It never blocks.

use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::merge;
use crate::model::{Phase, Run, Step};
use crate::pipeline::{Ctx, set_prompt};
use crate::review::ReviewInput;
use crate::security::{self, SecurityReview, Status};
use crate::start::{task, text};
use crate::store;
use crate::worktree::changed_files;

/// How much of the diff the pass's prompt carries.
const DIFF_CHARS: usize = 60_000;

/// What `run.security` carries: a run's finished pass.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecurityEvent {
    /// The run's id.
    pub run: String,
    pub project: String,
    pub task: String,
    pub security: SecurityReview,
}

/// Start the security reviewer on the run's head.
pub(crate) fn start(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let t = task(cx.runner, cx.kernel, &run.project, &run.task)?;
    let head = crate::worktree::head(&run.worktree)?;
    let diff = merge::diff_text(&run.worktree, DIFF_CHARS)?;
    let prompt = security::prompt(&ReviewInput {
        task_id: &run.task,
        title: text(&t, "title"),
        body: text(&t, "body"),
        round: run.round,
        base: &run.worktree.base_sha,
        head: &head,
        diff: &diff,
        ..ReviewInput::default()
    });
    set_prompt(cx.kernel, &run.id, prompt)?;
    let config = &cx.config.security;
    let pass = SecurityReview {
        head,
        round: run.round,
        model: config.model_for(run.adapter),
        effort: config.effort.clone(),
        status: Status::Running,
        findings: Vec::new(),
        error: None,
        at_ms: kernel::now_ms(),
    };
    let model = pass.model.clone().unwrap_or_else(|| "its default".into());
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.security = Some(pass.clone());
        Ok(())
    })?;
    cx.log(
        &run.id,
        "security",
        &format!(
            "a security reviewer ({model}, {} effort) is reading the diff",
            config.effort
        ),
    )?;
    cx.runner.start_phase(cx.kernel, &run.id, Phase::Security)?;
    Ok(())
}

/// Read the finished pass onto the run, record its findings on the task,
/// tell anyone following, and go on: to a review when one is wanted, else
/// to the pull request.
pub(crate) fn judge(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let changed = changed_files(&run.worktree)?;
    let review = crate::pull::wants_review(&cx.config, run, &changed);
    let Some(mut pass) = run.security.clone() else {
        cx.log(&run.id, "security", "no security pass was started")?;
        cx.step(&run.id, &Step::SecurityReviewed { review })?;
        return Ok(());
    };
    if pass.status == Status::Running {
        let said = cx
            .kernel
            .read(|c| store::last_text(c, &run.id, "result", Phase::Security))?
            .unwrap_or_default();
        match security::parse(&said) {
            Ok(found) => {
                pass.status = Status::Done;
                pass.findings = found;
            }
            Err(why) => {
                pass.status = Status::Failed;
                pass.error = Some(format!("its answer could not be read: {why}"));
            }
        }
    }
    pass.at_ms = kernel::now_ms();
    for f in &pass.findings {
        let mut entry = serde_json::to_value(f).unwrap_or_default();
        entry["run"] = Value::from(run.id.clone());
        entry["round"] = Value::from(run.round);
        entry["raisedBy"] = Value::from("security");
        let _ = cx.op(
            "task.append",
            json!({ "project": run.project, "id": run.task, "kind": "finding", "entry": entry }),
        );
    }
    let said = match pass.status {
        Status::Failed => format!(
            "security round {}: {}",
            run.round,
            pass.error.as_deref().unwrap_or("it failed")
        ),
        _ => format!(
            "security round {}: {} finding(s), {} high or critical",
            run.round,
            pass.findings.len(),
            pass.high()
        ),
    };
    cx.log(&run.id, "security", &said)?;
    if pass.high() > 0 {
        cx.comment(
            run,
            &format!(
                "Run {}: its security review found {} high or critical finding(s) at {}. It \
                 is in Needs you; sending it back passes them on.",
                run.id,
                pass.high(),
                pass.head
            ),
        );
    }
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.security = Some(pass.clone());
        Ok(())
    })?;
    cx.kernel.write(|w| {
        w.emit(
            "run.security",
            &SecurityEvent {
                run: run.id.clone(),
                project: run.project.clone(),
                task: run.task.clone(),
                security: pass.clone(),
            },
        )
    })?;
    cx.step(&run.id, &Step::SecurityReviewed { review })?;
    Ok(())
}
