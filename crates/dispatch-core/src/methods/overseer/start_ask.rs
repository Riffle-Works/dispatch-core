//! What the Overseer is answered when it asks for a start: a gate of its
//! own, or the request that stands for it already, and why.

use kernel::Kernel;
use kernel::rpc::RpcError;

use super::act::{ActParams, Outcome};
use super::act_api::{Action, Settled, get, record};
use super::start_once::{self, Asked, First};
use crate::methods::task::board::Board;

/// Whether a start is asked.
pub enum Once {
    /// Ask, for this reason.
    Ask(String),
    /// Do not: this is what it comes to.
    Instead(Box<Action>),
}

/// Compare the start `p`, recorded as action `id`, with those waiting. Call
/// it, and raise the gate, holding [`start_once::asking`].
pub fn once(
    board: &Board,
    kernel: &Kernel,
    id: &str,
    conversation: Option<&str>,
    p: &ActParams,
    reason: String,
) -> Result<Once, RpcError> {
    let asked = match start_once::ask(board, kernel, conversation, p) {
        Ok(asked) => asked,
        Err(err) => {
            forget(kernel, id)?;
            return Err(err);
        }
    };
    let action = match asked {
        Asked::New => return Ok(Once::Ask(reason)),
        Asked::Replaces => {
            return Ok(Once::Ask(format!(
                "It replaces the request that waited for this task, which asked for something \
                 else. {reason}"
            )));
        }
        Asked::Waits(first) => {
            forget(kernel, id)?;
            let said = "This start is already waiting in Needs you, so it was not asked again.";
            instead(kernel, &first, said)?
        }
        Asked::Answered(first) => {
            forget(kernel, id)?;
            let said = "Your person just answered the request that waited for this task, so \
                        nothing more was asked.";
            instead(kernel, &first, said)?
        }
        Asked::Over(why) => {
            let outcome = Outcome::said(format!("not asked, nothing started: {why}"));
            let settled = Settled {
                state: "closed",
                outcome: &outcome,
                consent: None,
            };
            record(kernel, id, &settled, None)?
        }
    };
    Ok(Once::Instead(Box::new(action)))
}

/// Drop action `id`, which was never asked: another stands for it.
fn forget(kernel: &Kernel, id: &str) -> Result<(), RpcError> {
    kernel.write(|w| {
        w.conn()
            .execute("DELETE FROM overseer_actions WHERE id = ?1", [id])?;
        Ok(())
    })
}

/// Answer with action `first` in place of a new one, saying why, and who
/// hears what came of it.
fn instead(kernel: &Kernel, first: &First, why: &str) -> Result<Action, RpcError> {
    let action = get(kernel, &first.id)?;
    let hears = if first.elsewhere {
        "It was asked in another conversation, which is told what they decide; \
         `overseer_attention` shows whether it still waits."
    } else {
        "A later turn tells you what they decide."
    };
    let reason = action.reason.as_deref().unwrap_or_default();
    Ok(Action {
        reason: Some(format!("{why} {hears} {reason}").trim().to_owned()),
        ..action
    })
}
