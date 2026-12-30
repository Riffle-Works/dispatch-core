//! What a message's thread hears back: one line, once, when the fix for its
//! task has merged. Nothing else is ever said in Slack, and nothing when
//! replies are off.

use integrate::http::Http;
use kernel::Kernel;
use kernel::rpc::RpcError;
use runner::forge::Forge;

use super::config::Config;
use super::made::{self, Stands, Waiting};
use super::merged::{Fix, fix};
use super::rest::{Failed, Rest};
use crate::methods::project;
use crate::methods::task::board::Board;

/// Replies posted at most per look, so a backlog goes out at Slack's pace.
const PER_LOOK: usize = 5;
/// How often GitHub is asked about one pull request.
const ASK_EVERY_MS: i64 = 5 * 60 * 1000;
/// The first wait after Slack could not be reached; each one after doubles
/// it, up to an hour.
const FIRST_RETRY_MS: i64 = 30_000;
const MAX_RETRY_MS: i64 = 60 * 60 * 1000;

/// The one line. Only the core's own words and a number: no title, link or
/// name, since a channel may be shared with people outside the company.
pub fn words(pull: Option<u64>) -> String {
    match pull {
        Some(n) => format!("A fix for this has merged (pull request #{n})."),
        None => "A fix for this has merged.".to_owned(),
    }
}

/// When to try again after `tries` tries.
fn again(now: i64, tries: u32) -> i64 {
    now + FIRST_RETRY_MS
        .saturating_mul(1_i64 << tries.min(20))
        .min(MAX_RETRY_MS)
}

/// How a refused reply stands: Slack's refusals of a token can be mended by
/// the person, so it waits for that; any other is final.
fn refused(failed: &Failed, now: i64, tries: u32) -> Stands {
    let why = failed.words();
    match failed {
        Failed::Later(s) => {
            Stands::Again(now + i64::try_from(*s).unwrap_or(60).min(3600) * 1000, why)
        }
        Failed::Refused(e)
            if [
                "invalid_auth",
                "not_authed",
                "account_inactive",
                "token_revoked",
                "token_expired",
                "missing_scope",
            ]
            .contains(&e.as_str()) =>
        {
            Stands::Again(now + MAX_RETRY_MS, why)
        }
        // Slack's own trouble, said before anything was posted.
        Failed::Refused(e) if e == "internal_error" || e == "service_unavailable" => {
            Stands::Again(again(now, tries), why)
        }
        Failed::Refused(_) => Stands::Failed(why),
        Failed::Unsure(_) => Stands::Failed(format!("{why}; it may not have arrived")),
    }
}

fn stand(kernel: &Kernel, task: &str, how: &Stands) -> Result<(), RpcError> {
    kernel.write(|w| made::stands(w.conn(), task, how))
}

/// Post one reply. No answer to it may mean that it got there, so it is
/// then left as it is and never posted twice.
fn post<H: Http>(
    kernel: &Kernel,
    slack: &Rest<H>,
    w: &Waiting,
    text: &str,
    now: i64,
) -> Result<(), RpcError> {
    stand(kernel, &w.task, &Stands::Sending)?;
    let how = match slack.reply(&w.channel, &w.ts, text) {
        Ok(()) => Stands::Sent,
        Err(failed) => refused(&failed, now, w.tries),
    };
    stand(kernel, &w.task, &how)
}

/// Whether Slack answers this token at all, asked before the first reply of
/// a look: when it does not, surely nothing was posted, so it is safe to
/// try again. Else how the reply stands.
fn reach<H: Http>(slack: &Rest<H>, now: i64, tries: u32) -> Result<(), Stands> {
    slack.whose().map(drop).map_err(|failed| match failed {
        Failed::Unsure(_) => Stands::Again(again(now, tries), failed.words()),
        other => refused(&other, now, tries),
    })
}

/// Look at every message still waiting for its fix, and answer those whose
/// fix merged. With replies off, or in a channel no longer watched, a merge
/// is only noted, so turning them on later says nothing about the past.
pub fn look<H: Http>(
    kernel: &Kernel,
    board: &Board,
    forge: &dyn Forge,
    config: &Config,
    slack: Option<&Rest<H>>,
    now: i64,
) -> Result<(), RpcError> {
    kernel.write(|w| made::give_up_unfinished(w.conn()))?;
    let mut posted = 0;
    for w in kernel.read(|conn| made::waiting(conn, now))? {
        // A project that is gone has nothing left to merge.
        let Ok(p) = kernel.read(|conn| project::resolve(conn, &w.project)) else {
            continue;
        };
        let number = match fix(kernel, board, forge, &p, &w.task) {
            Ok(Fix::Merged(number)) => number,
            Ok(Fix::Open) => continue,
            Ok(Fix::Asked) => {
                kernel.write(|tx| made::look_again(tx.conn(), &w.task, now + ASK_EVERY_MS))?;
                continue;
            }
            Err(e) => {
                crate::server::log(&format!("slack: look at {}: {}", w.task, e.message));
                continue;
            }
        };
        let wanted = config.replies && config.channels.contains(&w.channel);
        match slack.filter(|_| wanted) {
            None => stand(kernel, &w.task, &Stands::Off)?,
            Some(slack) if posted < PER_LOOK => {
                if posted == 0
                    && let Err(how) = reach(slack, now, w.tries)
                {
                    // The rest would hear the same: they wait too.
                    return stand(kernel, &w.task, &how);
                }
                posted += 1;
                post(kernel, slack, &w, &words(number), now)?;
            }
            Some(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_names_only_the_pull_request() {
        assert_eq!(
            words(Some(57)),
            "A fix for this has merged (pull request #57)."
        );
        assert_eq!(words(None), "A fix for this has merged.");
    }

    #[test]
    fn only_what_surely_was_not_posted_is_tried_again() {
        let how = |f: Failed| refused(&f, 0, 1);
        assert!(matches!(how(Failed::Unsure("x".into())), Stands::Failed(_)));
        assert!(matches!(
            how(Failed::Refused("is_archived".into())),
            Stands::Failed(_)
        ));
        assert!(matches!(how(Failed::Later(7)), Stands::Again(7000, _)));
        assert!(matches!(
            how(Failed::Refused("token_revoked".into())),
            Stands::Again(MAX_RETRY_MS, _)
        ));
        assert_eq!(again(0, 1), 2 * FIRST_RETRY_MS);
        assert_eq!(again(0, 99), MAX_RETRY_MS);
    }
}
