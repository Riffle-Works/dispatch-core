//! Whether an action the Overseer asks for goes ahead now, and on whose
//! word; and, in an automation's dry run, recording it as planned instead.

use kernel::Kernel;
use kernel::methods::Ctx;
use kernel::rpc::RpcError;

use super::act::{ActParams, Outcome};
use super::act_api::{Action, Settled, record};
use super::consent::{Consent, use_asked};
use super::grants::granted;
use super::make;

/// The grant kinds an action needs to go ahead without asking.
fn needs(p: &ActParams) -> Vec<&str> {
    if make::is_make(&p.kind) {
        make::kinds(p)
    } else {
        vec![p.kind.as_str()]
    }
}

/// Whether the action goes ahead now, and on whose word: the operator
/// calling, every kind it needs granted, or its person's own words in the
/// running turn (`consent`). `None` asks through a gate, as a dispatch with
/// the Overseer's context always does. A firing of an automation may also
/// take what that automation grants, in its own conversation only.
pub(super) fn consent_now(
    ctx: &Ctx<'_>,
    conversation: Option<&str>,
    p: &ActParams,
) -> Result<Option<Consent>, RpcError> {
    let Some(c) = conversation else {
        return Ok(Some(Consent::Operator));
    };
    if make::always_asks(p) {
        return Ok(None);
    }
    let firing = ctx
        .kernel
        .read(|conn| crate::methods::automation::firing_of(conn, c))?;
    let all_granted = ctx.kernel.read(|conn| {
        needs(p).iter().try_fold(true, |ok, kind| {
            let by_automation = firing.as_ref().is_some_and(|f| f.allows(kind, &p.task));
            Ok(ok && (by_automation || granted(conn, kind, c)?))
        })
    })?;
    if all_granted {
        return Ok(Some(Consent::Granted));
    }
    Ok(ctx
        .kernel
        .write(|w| use_asked(w.conn(), c))?
        .map(Consent::Asked))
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
