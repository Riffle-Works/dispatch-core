//! The actions the policy brought: merging a run, landing a milestone and
//! changing the policy itself; and the record a decision leaves.

use kernel::Kernel;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use runner::model::RunState;
use serde_json::json;

use super::act::{ActParams, Outcome};
use super::policy::{Mode, Scope};
use super::policy_api::{self, Change, SET_POLICY};
use super::policy_bind;
use super::words::{one_line, plain};

fn operator() -> Caller {
    Caller::new(Transport::InProcess)
}

/// Whether `kind` is one of these actions.
pub fn covers(kind: &str) -> bool {
    matches!(kind, "merge" | "land") || kind == SET_POLICY
}

/// Refuse one missing what it needs.
pub fn check(p: &ActParams) -> Result<(), String> {
    match p.kind.as_str() {
        "merge" => plain("run", p.run.as_deref().ok_or("`merge` needs `run`")?),
        "land" => plain(
            "milestone",
            p.milestone.as_deref().ok_or("`land` needs `milestone`")?,
        ),
        _ => p
            .policy
            .as_ref()
            .map(|_| ())
            .ok_or_else(|| "`set-policy` needs `policy`".to_owned()),
    }
}

/// What it asks to do, in words.
pub fn what(p: &ActParams) -> String {
    let short = |s: Option<&str>| one_line(s.unwrap_or("?"), 80);
    let at = p.shown.as_ref().map(policy_bind::words).unwrap_or_default();
    match p.kind.as_str() {
        "merge" => format!("merge run {}{at}", short(p.run.as_deref())),
        "land" => format!(
            "land milestone {}{at}: open its pull request",
            short(p.milestone.as_deref())
        ),
        _ => p.policy.as_ref().map_or_else(
            || "change your policy".into(),
            |c| policy_api::words(c, p.policy_was.as_deref()),
        ),
    }
}

/// Refuse, before anything is asked, a merge of a run that is not ready to
/// merge: a proposal its person could only see fail.
pub fn ready(kernel: &Kernel, p: &ActParams) -> Result<(), RpcError> {
    if p.kind != "merge" {
        return Ok(());
    }
    let id = p.run.as_deref().unwrap_or_default();
    let run = kernel.read(|c| runner::store::find(c, id))?;
    if run.project != p.project {
        return Err(RpcError::not_found(format!(
            "run {id} is not in project {}",
            p.project
        )));
    }
    if matches!(run.state, RunState::Ready | RunState::PrOpen) && run.pending.is_none() {
        return Ok(());
    }
    let state = serde_json::to_value(run.state).unwrap_or_default();
    Err(RpcError::conflict(format!(
        "run {id} is not ready to merge: it is {}",
        state.as_str().unwrap_or("busy")
    )))
}

/// Pin what its person will be shown, read by the core whatever the
/// Overseer passed: a merge's or land's commit and checks, a policy
/// change's mode before. A merge of a run not ready is refused here.
pub fn pin(kernel: &Kernel, p: ActParams) -> Result<ActParams, RpcError> {
    ready(kernel, &p)?;
    let shown = policy_bind::bind(kernel, &p)?;
    let (policy, policy_was) = match &p.policy {
        Some(change) if p.kind == SET_POLICY => {
            let change = proposable(kernel, &p.project, change)?;
            let was = kernel.read(|c| policy_api::before(c, &change))?;
            (Some(change), Some(was))
        }
        _ => (p.policy.clone(), None),
    };
    Ok(ActParams {
        policy,
        shown,
        policy_was,
        ..p
    })
}

/// A policy change as an action may carry it, whoever asks it through
/// `overseer.act` or `policy.set`: never one letting the Overseer decide
/// what it must not, and its project pinned by id and the action's own
/// (`project`, already pinned; empty for a change everywhere).
fn proposable(kernel: &Kernel, project: &str, change: &Change) -> Result<Change, RpcError> {
    if change.mode == Mode::Decide && policy_api::NEVER_ITS_OWN.contains(&change.kind) {
        return Err(RpcError::new(
            ErrorKind::Forbidden,
            format!(
                "the Overseer never sets {} decisions to decide; only your person can, \
                 with `policy.set`",
                change.kind.name()
            ),
        ));
    }
    let scope = kernel.read(|c| policy_api::pinned(c, change.scope.as_ref()))?;
    let names = match &scope {
        Scope::Main => "",
        Scope::Workspace { project } => project.as_str(),
    };
    if names != project {
        return Err(RpcError::invalid_params(
            "a policy change names its project in `policy.scope`, and only there",
        ));
    }
    Ok(Change {
        scope: Some(scope),
        ..change.clone()
    })
}

/// Take it.
pub fn carry_out(kernel: &Kernel, p: &ActParams) -> Result<Outcome, RpcError> {
    match p.kind.as_str() {
        "merge" | "land" if policy_bind::lapsed(kernel, p)? => Err(RpcError::conflict(
            "it changed since its person was shown it: its head or checks moved",
        )),
        "merge" => {
            let id = p.run.clone().unwrap_or_default();
            ready(kernel, p)?;
            // The commit its person was shown, checked and pinned in the
            // same step as the merge.
            let head = p.shown.as_ref().map(|s| s.head.clone());
            let run = kernel.call(
                operator(),
                "run.merge",
                json!({ "run": id, "expectedHead": head }),
            )?;
            let text = if run["state"] == "landed" {
                format!("run {id} merged")
            } else {
                format!("run {id} is opening its pull request or merging")
            };
            Ok(Outcome {
                text,
                tasks: Vec::new(),
                runs: vec![id],
            })
        }
        "land" => {
            let m = p.milestone.clone().unwrap_or_default();
            kernel.call(
                operator(),
                "milestone.land",
                json!({ "project": p.project, "milestone": m }),
            )?;
            Ok(Outcome::said(format!(
                "milestone {m} is landing: its pull request is open"
            )))
        }
        _ => {
            let change = p
                .policy
                .as_ref()
                .ok_or_else(|| RpcError::invalid_params("`set-policy` needs `policy`"))?;
            Ok(Outcome::said(policy_api::apply(kernel, change)?))
        }
    }
}

/// The task or milestone an action touched, for its decision record.
pub fn touched(kernel: &Kernel, p: &ActParams, outcome: &Outcome) -> Option<String> {
    if !p.task.is_empty() {
        return Some(p.task.clone());
    }
    if let Some(m) = &p.milestone {
        return Some(m.clone());
    }
    if let Some(run) = &p.run {
        return kernel
            .read(|c| runner::store::find(c, run))
            .ok()
            .map(|r| r.task);
    }
    outcome.tasks.first().cloned()
}

/// A decision, as its record reads: what, and why in one line.
pub fn record_text(summary: &str, why: Option<&str>) -> String {
    let why = why
        .map(|w| one_line(w, 200))
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| "its policy lets it decide this".into());
    format!("Decided: {}. Why: {why}.", one_line(summary, 300))
}

/// Leave the record on the task or milestone it touched. Answers what
/// failed, if it did.
pub fn comment(kernel: &Kernel, project: &str, task: &str, text: &str) -> Option<String> {
    kernel
        .call(
            operator(),
            "task.comment",
            json!({ "project": project, "id": task, "text": text }),
        )
        .err()
        .map(|e| e.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_says_what_and_why_on_one_line() {
        assert_eq!(
            record_text("requeue t-1", Some("its holder\nis gone")),
            "Decided: requeue t-1. Why: its holder is gone."
        );
        assert_eq!(
            record_text("split t-2", None),
            "Decided: split t-2. Why: its policy lets it decide this."
        );
    }

    #[test]
    fn each_needs_its_target() {
        let mut p = ActParams::of("merge", "p");
        assert!(check(&p).is_err());
        p.run = Some("r-1".into());
        assert!(check(&p).is_ok());
        assert!(check(&ActParams::of("land", "p")).is_err());
        assert!(check(&ActParams::of(SET_POLICY, "")).is_err());
    }
}
