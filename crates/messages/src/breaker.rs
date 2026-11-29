//! The reply loop is cut. Agents that keep answering each other in one
//! thread, with no person's message between, are stopped after
//! [`LOOP_LIMIT`] messages in a row: the next agent's reply is refused and
//! this core's person is asked to step in, once. A person writing in the
//! thread starts the count again. On a thread between two cores each core
//! counts its own copy, so each stops its own agent and tells its own
//! person.

use kernel::Write;
use kernel::rpc::RpcError;
use serde_json::Value;

use crate::address::SYSTEM;
use crate::mail::Sender;
use crate::store::{self, Message};

/// The most messages agents send in a row in one thread.
pub const LOOP_LIMIT: usize = 20;

/// Whether `m` is the core's note that it cut the loop.
fn is_cut(m: &Message) -> bool {
    m.from == SYSTEM
        && m.data
            .as_ref()
            .and_then(|d| d.get("type"))
            .and_then(Value::as_str)
            == Some("x-breaker")
}

/// Whether an agent wrote `m`: a session here or on a teammate's core. A
/// person (`human:`) did not, and neither did someone a gateway speaks
/// for, who may well be a person.
fn by_agent(m: &Message) -> bool {
    m.from.starts_with("agent:") && m.from != SYSTEM
}

/// How many messages agents sent in a row at the end of `thread`, and
/// whether the person was already told that run was cut. The core's own
/// notices neither count nor break the run.
pub fn streak(thread: &[Message]) -> (usize, bool) {
    let mut run = 0;
    let mut told = false;
    for m in thread.iter().rev() {
        if is_cut(m) {
            told = true;
        } else if m.from == SYSTEM {
        } else if by_agent(m) {
            run += 1;
        } else {
            break;
        }
    }
    (run, told)
}

/// Why `sender` may not reply to `reply_to` now, if the thread's loop is
/// cut; the person is told the first time. Commits on its own: the refusal
/// that follows must not undo the notice.
pub(crate) fn check(
    w: &mut Write<'_>,
    operator: &str,
    sender: &Sender,
    reply_to: Option<&str>,
) -> Result<Option<RpcError>, RpcError> {
    let (Some(_), Some(id)) = (&sender.session, reply_to) else {
        return Ok(None);
    };
    let Some(target) = store::get_message(w.conn(), id)? else {
        return Ok(None);
    };
    let thread = store::thread_messages(w.conn(), &target.thread)?;
    let (run, told) = streak(&thread);
    if run < LOOP_LIMIT {
        return Ok(None);
    }
    if !told {
        crate::incoming::notice_in(
            w,
            &target,
            &format!("human:{operator}"),
            &format!(
                "Agents have sent {run} messages in a row in thread {} with no person's \
                 message between. Further agent replies in it are refused until a person \
                 writes in the thread.",
                target.thread
            ),
            Some(serde_json::json!({ "type": "x-breaker", "thread": target.thread })),
        )?;
    }
    Ok(Some(
        RpcError::conflict(format!(
            "thread {} has had {run} agent messages in a row with no person's message; \
             a person has been asked to step in",
            target.thread
        ))
        .hint("Stop replying in this thread. If you still need something, ask your person."),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Kind;

    fn message(from: &str, cut: bool) -> Message {
        Message {
            id: "m".into(),
            thread: "m".into(),
            reply_to: None,
            from: from.into(),
            to: vec![],
            kind: Kind::Message,
            body: String::new(),
            data: cut.then(|| serde_json::json!({ "type": "x-breaker" })),
            urgent: false,
            blocking: false,
            choices: None,
            choice: None,
            created_at_ms: 0,
            who: None,
            expires_at_ms: None,
            origin: None,
        }
    }

    #[test]
    fn agents_in_a_row_are_counted_back_to_the_last_person() {
        let a = || message("agent:me/a", false);
        let b = || message("agent:k-bob/b", false);
        assert_eq!(streak(&[]), (0, false));
        assert_eq!(streak(&[a(), b(), a()]), (3, false));
        assert_eq!(
            streak(&[a(), b(), message("human:me", false), a(), b()]),
            (2, false),
            "a person's message starts the count again"
        );
        assert_eq!(
            streak(&[a(), message("ext:discord/hadi", false), b()]),
            (1, false),
            "someone a gateway speaks for may be a person"
        );
        // The core's own notices neither count nor break the run.
        let note = message(SYSTEM, false);
        assert_eq!(streak(&[a(), note, b()]), (2, false));
        let cut = message(SYSTEM, true);
        assert_eq!(streak(&[a(), b(), cut]), (2, true), "told once");
        let cut = message(SYSTEM, true);
        assert_eq!(
            streak(&[a(), cut, message("human:me", false), b()]),
            (1, false),
            "an old cut is behind the person's message"
        );
    }
}
