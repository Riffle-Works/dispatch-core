//! The Overseer out of usage: a turn that failed because its agent hit a
//! usage limit, a quota or a rate limit stops the conversation's own
//! turns until its person tries again (`overseer.retry`, or a line of
//! theirs), or, once, the core does when the agent said its usage resets
//! and its person turned that on (`usage.configure`).

use std::sync::Mutex;

use kernel::Kernel;
use kernel::methods::Caller;
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::flag::Waiting;
use super::live::{Live, save};
use super::store::{self, Conversation};

/// Why the Overseer's turns stopped: its agent ran out of usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutOfUsage {
    /// When the turn failed, in milliseconds since 1970.
    #[serde(rename = "failedAtMs")]
    pub failed: i64,
    /// When the agent said its usage resets, when it named a time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    /// When the core tries again by itself, once: set when its person
    /// turned on `usage.configure --retry-at-reset` and the time is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at_ms: Option<i64>,
}

/// Whether a turn's error says the agent ran out of usage. `retry` when
/// the core is to try again by itself at reset.
pub fn out_of_usage(error: &str, now_ms: i64, retry: bool) -> Option<OutOfUsage> {
    let offsets = |zone: Option<&str>| crate::platform::utc_offset(zone);
    let limit = runner::limit::usage_limit(error, now_ms, &offsets)?;
    Some(OutOfUsage {
        failed: now_ms,
        resets_at_ms: limit.resets_at_ms,
        retry_at_ms: limit.resets_at_ms.filter(|_| retry),
    })
}

/// Whether the core should try again by itself at reset when `c`'s turn
/// runs out of usage now.
pub fn retry_wanted(conn: &rusqlite::Connection, c: &Conversation) -> Result<bool, RpcError> {
    Ok(runner::retry::settings::read(conn)?.retry_at_reset && !c.retried_at_reset)
}

/// This machine's offset from UTC, read at most every ten minutes.
pub fn local_offset(now_ms: i64) -> Option<i32> {
    static SEEN: Mutex<Option<(i64, Option<i32>)>> = Mutex::new(None);
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match *seen {
        Some((at, offset)) if now_ms - at < 600_000 => offset,
        _ => {
            let offset = crate::platform::utc_offset(None);
            *seen = Some((now_ms, offset));
            offset
        }
    }
}

/// Try again, once, each conversation whose usage reset and whose person
/// asked for that.
pub fn at_reset(kernel: &Kernel, live: &Live) -> Result<(), RpcError> {
    let now = kernel::now_ms();
    let due: Vec<String> = kernel.write(|w| {
        if !runner::retry::settings::read(w.conn())?.retry_at_reset {
            return Ok(Vec::new());
        }
        let mut due = Vec::new();
        for mut c in store::list(w.conn())? {
            let ready = c
                .out_of_usage
                .and_then(|o| o.retry_at_ms)
                .is_some_and(|at| at <= now);
            if ready && !c.state.busy() {
                c.out_of_usage = None;
                c.retried_at_reset = true;
                save(w, &mut c)?;
                due.push(c.id);
            }
        }
        Ok(due)
    })?;
    for id in due {
        live.start_turn(kernel, &id)?;
    }
    Ok(())
}

/// Answer a `usage-limit` item for the person (`overseer.answer`): `retry`
/// tries the run or the conversation again where it stopped; `stop`
/// leaves it stopped and stops listing it.
pub fn answer(
    kernel: &Kernel,
    operator: Caller,
    w: &Waiting,
    choice: &str,
) -> Result<String, RpcError> {
    match (choice, w.run.is_some()) {
        ("stop", _) => {
            kernel.write(|wr| super::flag_api::dismiss(wr.conn(), &w.item))?;
            Ok(format!("{} stays stopped", w.item))
        }
        (_, true) => {
            kernel.call(operator, "run.retry", json!({ "run": w.item }))?;
            Ok(format!("run {} is tried again where it stopped", w.item))
        }
        (_, false) => {
            kernel.call(
                operator,
                "overseer.retry",
                json!({ "conversation": w.item }),
            )?;
            Ok(format!(
                "the Overseer's conversation {} is tried again",
                w.item
            ))
        }
    }
}
