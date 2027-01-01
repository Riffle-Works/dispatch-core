//! Whether an action the Overseer asks for goes ahead now, and on whose
//! word; and, in an automation's dry run, recording it as planned instead.

use kernel::Kernel;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use rusqlite::Connection;

use super::act::{ActParams, Outcome};
use super::act_api::{Action, Settled, record};
use super::consent::{Consent, use_asked};
use super::grants::granted;
use super::make;
use super::policy::{self, Mode, Scope};
use super::policy_api::SET_POLICY;
use crate::methods::automation::FiringOf;
use crate::methods::project::Project;
use crate::methods::task::board::Board;

/// The grant kinds an action needs to go ahead without asking.
pub(super) fn needs(p: &ActParams) -> Vec<&str> {
    if make::is_make(&p.kind) {
        make::kinds(p)
    } else {
        vec![p.kind.as_str()]
    }
}

/// Where the policy is read for an action: its project, or everywhere.
pub(super) fn scope_of(p: &ActParams) -> Scope {
    if p.project.is_empty() {
        Scope::Main
    } else {
        Scope::Workspace {
            project: p.project.clone(),
        }
    }
}

/// Whether a grant covers `kind` for `conversation`: one of that action
/// kind, or of the kind of decision it is.
fn covered(conn: &Connection, kind: &str, conversation: &str) -> Result<bool, RpcError> {
    if granted(conn, kind, conversation)? {
        return Ok(true);
    }
    match policy::of_action(kind) {
        Some(k) if k.name() != kind => granted(conn, k.name(), conversation),
        _ => Ok(false),
    }
}

/// The task an action acts on: the one it names, else its run's. An
/// action keyed by a run acts on that run's task, so a firing's hold to
/// one task, and its check for outside text, reach it too. A run not
/// found leaves it on no task anyone has.
fn target(conn: &Connection, p: &ActParams) -> String {
    if !p.task.is_empty() {
        return p.task.clone();
    }
    match p.run.as_deref().filter(|r| !r.is_empty()) {
        Some(run) => {
            runner::store::find(conn, run).map_or_else(|_| format!("{run}:gone"), |r| r.task)
        }
        None => String::new(),
    }
}

/// Whether the action goes ahead now, and on whose word: the operator
/// calling, every kind it needs granted, its person's own words in the
/// running turn (`consent`), or the policy letting the Overseer decide.
/// [`Consent::Gate`] asks through a gate, as an `ask`, a change to the
/// policy and a dispatch with the Overseer's context always do;
/// [`Consent::Proposed`] waits on its person's yes, as a merge and a land
/// always do. A firing of an automation may also take what that automation
/// grants, in its own conversation only, and never decides on its own;
/// when no task set it off, never on a task whose text came from outside,
/// whether the action names the task or its run (`target`).
pub(super) fn consent_now(
    ctx: &Ctx<'_>,
    board: &Board,
    project: Option<&Project>,
    conversation: Option<&str>,
    p: &ActParams,
) -> Result<Consent, RpcError> {
    let Some(c) = conversation else {
        return Ok(Consent::Operator);
    };
    // A change to the person's own policy is theirs to make explicitly,
    // seeing it before and after: never granted, decided or relayed.
    if p.kind == SET_POLICY {
        return Ok(Consent::Gate);
    }
    let kinds = needs(p);
    let mode = ctx
        .kernel
        .read(|conn| policy::of_kinds(conn, &kinds, &scope_of(p)))?;
    if make::always_asks(p) || mode == Mode::Ask {
        return Ok(Consent::Gate);
    }
    // A merge or a land is only ever the person's yes to the proposal
    // naming the run, the commit and the checks it lands: never a line of
    // theirs, a grant or the policy's decide.
    if matches!(p.kind.as_str(), "merge" | "land") {
        return Ok(Consent::Proposed);
    }
    let firing = ctx
        .kernel
        .read(|conn| crate::methods::automation::firing_of(conn, c))?;
    let every = ctx.kernel.read(|conn| {
        let task = target(conn, p);
        let outside = match &firing {
            Some(f) if f.task.is_none() && !task.is_empty() => {
                // A task in no project known here is not known to be inside.
                match project {
                    Some(project) => {
                        crate::methods::automation::task_from_outside(conn, board, project, &task)?
                    }
                    None => true,
                }
            }
            _ => false,
        };
        all_granted(firing.as_ref(), &kinds, &task, outside, |kind| {
            covered(conn, kind, c)
        })
    })?;
    if every {
        return Ok(Consent::Granted);
    }
    if firing.is_some() {
        // A firing's turn has no person's words to act on: it asks.
        return Ok(Consent::Proposed);
    }
    if let Some(line) = ctx.kernel.write(|w| use_asked(w.conn(), c))? {
        return Ok(Consent::Asked(line));
    }
    Ok(match mode {
        Mode::Decide => Consent::Decided,
        Mode::Propose | Mode::Ask => Consent::Proposed,
    })
}

/// Whether every kind an action needs is granted. In a firing's turn only
/// its automation's own approved grants count, held to the task that set
/// it off: never the person's standing grants (`standing`), which they
/// made for their own conversations, nor any other.
fn all_granted(
    firing: Option<&FiringOf>,
    kinds: &[&str],
    task: &str,
    outside: bool,
    standing: impl Fn(&str) -> Result<bool, RpcError>,
) -> Result<bool, RpcError> {
    if let Some(f) = firing {
        return Ok(kinds.iter().all(|kind| f.allows(kind, task, outside)));
    }
    kinds
        .iter()
        .try_fold(true, |ok, kind| Ok(ok && standing(kind)?))
}

/// In a dry run's turn, record the action as `planned` and take nothing:
/// no gate, no change. `None` in any other turn.
pub(super) fn plan_only(
    kernel: &Kernel,
    id: &str,
    conversation: &str,
) -> Result<Option<Action>, RpcError> {
    let dry = kernel
        .read(|conn| crate::methods::automation::firing_of(conn, conversation))?
        .is_some_and(|f| f.dry);
    if !dry {
        return Ok(None);
    }
    let outcome = Outcome::said("a dry run: planned, not taken".into());
    let settled = Settled {
        state: "planned",
        outcome: &outcome,
        consent: None,
    };
    record(kernel, id, &settled, None).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_firing_takes_only_its_own_grants_never_the_persons_standing_ones() {
        let standing = |_: &str| Ok(true);
        let held = FiringOf {
            grants: vec!["edit-task".into()],
            dry: false,
            task: Some("t-1".into()),
        };
        assert!(all_granted(Some(&held), &["edit-task"], "t-1", false, standing).unwrap());
        assert!(
            !all_granted(Some(&held), &["dispatch"], "t-1", false, standing).unwrap(),
            "a standing dispatch grant does not reach a firing"
        );
        assert!(
            !all_granted(Some(&held), &["edit-task"], "t-2", false, standing).unwrap(),
            "nor lifts its hold to one task"
        );
        let nothing = FiringOf {
            grants: Vec::new(),
            dry: false,
            task: None,
        };
        assert!(!all_granted(Some(&nothing), &["requeue"], "t-1", false, standing).unwrap());
        // The person's own conversations go by their grants as before.
        assert!(all_granted(None, &["requeue"], "t-1", false, standing).unwrap());
        assert!(!all_granted(None, &["requeue"], "t-1", false, |_: &str| Ok(false)).unwrap());
    }
}
