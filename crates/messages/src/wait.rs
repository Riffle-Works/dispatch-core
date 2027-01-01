//! `message.wait`: a blocking question is a wait the core holds. The call
//! comes back when the question is answered, when every delivery of it has
//! expired or failed, or when its time is up, and says which. An asker
//! loops on it instead of reading its inbox again and again.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use kernel::methods::{Access, Caller, MethodTable, method};
use kernel::rpc::RpcError;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::mail::Mail;
use crate::store::{self, Delivery, DeliveryState, Kind, Message};

/// The longest one call is held. A caller that wants longer calls again.
pub const MAX_WAIT_MS: u64 = 50_000;

/// How often a held call looks again with no bell: a guard, not the pace.
pub(crate) const LOOK_AGAIN: Duration = Duration::from_secs(1);

/// Rung whenever mail changes, so held calls look again at once.
static BELL: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());

/// Mail changed: every held call looks again. Rung inside the write that
/// changed it; a waiter then reads after that write, since reads take the
/// same lock.
pub(crate) fn ring() {
    let mut n = BELL
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *n += 1;
    BELL.1.notify_all();
}

pub(crate) fn rung() -> u64 {
    *BELL
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Sleep until the bell rings past `seen`, or `most` passes.
pub(crate) fn listen(seen: u64, most: Duration) {
    let guard = BELL
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    drop(
        BELL.1
            .wait_timeout_while(guard, most, |n| *n == seen)
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WaitParams {
    /// The question or handoff you sent.
    message: String,
    /// Hold the call at most this long (default and most: 50000).
    timeout_ms: Option<u64>,
}

/// Where a question stands for the one who asked it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WaitState {
    /// It has its answer.
    Answered,
    /// Its deadline passed with no answer: every delivery expired.
    Expired,
    /// It reached nobody: every delivery failed.
    Failed,
    /// Nothing yet; call again to keep waiting.
    Waiting,
}

/// What `message.wait` answers.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Waited {
    pub state: WaitState,
    /// The question.
    pub message: Message,
    /// Its answer, once there is one.
    pub answer: Option<Message>,
    /// Its deliveries as they stand: who has read it, where it failed.
    pub deliveries: Vec<Delivery>,
}

/// Where a question stands, from its answer and its deliveries.
pub fn settle(answered: bool, deliveries: &[Delivery]) -> WaitState {
    let over = |d: &Delivery| matches!(d.state, DeliveryState::Expired | DeliveryState::Failed);
    if answered {
        WaitState::Answered
    } else if deliveries.is_empty() || !deliveries.iter().all(over) {
        WaitState::Waiting
    } else if deliveries.iter().any(|d| d.state == DeliveryState::Expired) {
        WaitState::Expired
    } else {
        WaitState::Failed
    }
}

/// The question as it stands for `caller`: only the one who asked it, or
/// the operator, may wait on it.
fn look(mail: &Mail, conn: &Connection, caller: Caller, id: &str) -> Result<Waited, RpcError> {
    let sender = mail.sender(conn, caller)?;
    let missing = || RpcError::not_found(format!("no message `{id}` of yours"));
    let message = store::get_message(conn, id)?.ok_or_else(missing)?;
    if !sender.is_person() && message.from != sender.address {
        return Err(missing());
    }
    if !matches!(message.kind, Kind::Question | Kind::Handoff) {
        return Err(RpcError::invalid_params(
            "message: only a question or a handoff is waited on; it is what gets an answer",
        ));
    }
    let answer = store::answer_to(conn, &message.id)?;
    let deliveries = store::deliveries_of(conn, &message.id)?;
    Ok(Waited {
        state: settle(answer.is_some(), &deliveries),
        message,
        answer,
        deliveries,
    })
}

pub(crate) fn register(table: &mut MethodTable, mail: &Arc<Mail>) {
    let mail = mail.clone();
    table.add(
        method(
            "message.wait",
            "Wait for the answer to a question or handoff you sent.\n\n\
             The call is held until it is `answered`, until every delivery of it \
             `expired` (its deadline passed) or `failed`, or until `timeoutMs` (50 \
             seconds at most) is up, when it says `waiting`: call again to keep \
             waiting. Nothing is read or marked by waiting.",
            move |ctx, p: WaitParams| {
                let most =
                    Duration::from_millis(p.timeout_ms.unwrap_or(MAX_WAIT_MS).min(MAX_WAIT_MS));
                let until = Instant::now() + most;
                kernel::blocking(|| {
                    loop {
                        let seen = rung();
                        let now = ctx
                            .kernel
                            .read(|c| look(&mail, c, ctx.caller, &p.message))?;
                        let left = until.saturating_duration_since(Instant::now());
                        if now.state != WaitState::Waiting || left.is_zero() {
                            return Ok(now);
                        }
                        listen(seen, left.min(LOOK_AGAIN));
                    }
                })
            },
        )
        .reads()
        .positional(&["message"])
        .access(Access::Session),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Via;

    fn delivery(state: DeliveryState) -> Delivery {
        Delivery {
            id: "d-1".into(),
            message: "m-1".into(),
            recipient: "agent:me/a".into(),
            via: Via::Direct,
            state,
            updated_at_ms: 0,
            reason: None,
        }
    }

    #[test]
    fn a_wait_ends_on_an_answer_or_when_nobody_is_left_to_give_one() {
        use DeliveryState::{Answered, Expired, Failed, Held, Notified, Read};
        assert_eq!(settle(true, &[delivery(Answered)]), WaitState::Answered);
        assert_eq!(
            settle(true, &[delivery(Expired)]),
            WaitState::Answered,
            "a late answer counts"
        );
        for open in [Held, Notified, Read] {
            assert_eq!(settle(false, &[delivery(open)]), WaitState::Waiting);
            assert_eq!(
                settle(false, &[delivery(Expired), delivery(open)]),
                WaitState::Waiting,
                "someone may still answer"
            );
        }
        assert_eq!(settle(false, &[delivery(Expired)]), WaitState::Expired);
        assert_eq!(settle(false, &[delivery(Failed)]), WaitState::Failed);
        assert_eq!(
            settle(false, &[delivery(Failed), delivery(Expired)]),
            WaitState::Expired
        );
        assert_eq!(settle(false, &[]), WaitState::Waiting);
    }

    #[test]
    fn the_bell_wakes_a_listener_before_its_time_is_up() {
        let seen = rung();
        let started = Instant::now();
        let listener = std::thread::spawn(move || listen(seen, Duration::from_secs(30)));
        ring();
        listener.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        // One that rang already is not waited for.
        let started = Instant::now();
        listen(seen, Duration::from_secs(30));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
