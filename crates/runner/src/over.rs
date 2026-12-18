//! A run that is over asks its person nothing more: the questions its
//! agent left open are withdrawn, saying why, so they leave the person's
//! attention and a late reply is refused.

use kernel::Write;
use kernel::rpc::RpcError;

use crate::model::{Run, RunState};
use crate::runtime::Runner;
use crate::store;

/// Why a run in `state` withdraws its questions; `None` while it may still
/// want an answer.
pub fn why(state: RunState) -> Option<&'static str> {
    match state {
        RunState::Stopped => Some("the run stopped"),
        RunState::Failed => Some("the run failed"),
        RunState::Landed => Some("the run landed"),
        RunState::Closed => Some("the run's pull request closed"),
        _ => None,
    }
}

/// `run` was `before` and is now saved as it is: when that ended it,
/// withdraw what its agent asked.
pub(crate) fn ended(
    runner: &Runner,
    w: &mut Write<'_>,
    before: RunState,
    run: &Run,
) -> Result<(), RpcError> {
    match why(run.state) {
        Some(why) if !before.is_over() => withdraw(runner, w, &run.id, why).map(|_| ()),
        _ => Ok(()),
    }
}

/// Withdraw the open questions of every session `run`'s agent worked in.
fn withdraw(runner: &Runner, w: &mut Write<'_>, run: &str, why: &str) -> Result<usize, RpcError> {
    let Some(mail) = runner.mail() else {
        return Ok(0);
    };
    let mut from = Vec::new();
    for id in store::sessions_of(w.conn(), run)? {
        if let Some(s) = runner.sessions.reader.get(w.conn(), &id)? {
            from.push(s.address);
        }
    }
    mail.withdraw_questions(w, &from, why)
}

/// When the core starts: questions still open from runs that ended before
/// a core withdrew them. Answers how many runs had some.
pub fn withdraw_stale(runner: &Runner, w: &mut Write<'_>) -> Result<usize, RpcError> {
    let mut runs = Vec::new();
    for q in messages::store::open_questions(w.conn())? {
        let session = q.from.rsplit_once('/').map_or(q.from.as_str(), |(_, s)| s);
        if let Some((id, _)) = store::run_of_session(w.conn(), session)?
            && !runs.contains(&id)
        {
            runs.push(id);
        }
    }
    let mut n = 0;
    for id in runs {
        let Some(run) = store::get(w.conn(), &id)? else {
            continue;
        };
        if let Some(why) = why(run.state).filter(|_| run.state.is_over())
            && withdraw(runner, w, &id, why)? > 0
        {
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_run_that_is_over_withdraws_and_says_why() {
        assert_eq!(why(RunState::Stopped), Some("the run stopped"));
        assert_eq!(why(RunState::Failed), Some("the run failed"));
        assert_eq!(why(RunState::Landed), Some("the run landed"));
        assert!(why(RunState::Closed).is_some());
        for live in [
            RunState::Working,
            RunState::Waiting,
            RunState::Interrupted,
            RunState::Ready,
        ] {
            assert_eq!(why(live), None, "{live:?} may still want an answer");
        }
    }
}
