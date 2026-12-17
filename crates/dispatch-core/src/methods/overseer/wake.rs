//! The Overseer starting a turn on its own, to tell its person what came
//! in while nobody spoke. Kept cheap and bounded:
//!
//! - Only a new flag report (something waiting on the person) asks for
//!   one; care reports and Dispatch's notices wait for the person's line.
//! - Reports that arrive together share one turn: it starts once no new
//!   report has come for [`QUIET_MS`] (or the first has waited
//!   [`MOST_MS`]), with every report waiting by then.
//! - A report whose item the person answered before the turn starts is
//!   left out of it, and a turn left with nothing to say does not start.
//! - Never while a turn runs; the reports wait for the next.
//! - At most [`PER_HOUR`] such turns in any hour.
//! - Never while this core's Overseer is off or unwilling
//!   (`overseer.willing`): what was waiting is dropped, not saved up, and
//!   reaches the agent with the person's next line instead.
//!
//! A turn the person's line starts delivers the reports too, and clears
//! the wait.

use kernel::Kernel;
use kernel::rpc::RpcError;
use rusqlite::Connection;

use super::grants::willing;
use super::live::Live;
use super::store::{self, TalkState};

/// How long no new report must come before the turn starts.
pub const QUIET_MS: i64 = 5_000;
/// The longest the first report waits, however many follow it.
pub const MOST_MS: i64 = 60_000;
/// The most turns the Overseer starts on its own in an hour.
pub const PER_HOUR: usize = 12;
const HOUR_MS: i64 = 3_600_000;

/// Note that `conversation` has a new report waiting for a turn: the
/// first starts the wait, each one restarts the quiet window.
pub fn pending(conn: &Connection, conversation: &str, now_ms: i64) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO overseer_wake (conversation, since_ms, last_ms) VALUES (?1, ?2, ?2)
         ON CONFLICT (conversation) DO UPDATE SET last_ms = excluded.last_ms",
        (conversation, now_ms),
    )?;
    Ok(())
}

/// A turn delivered every waiting line: nothing waits for a wake.
pub fn delivered(conn: &Connection, conversation: &str) -> Result<(), RpcError> {
    conn.execute(
        "DELETE FROM overseer_wake WHERE conversation = ?1",
        [conversation],
    )?;
    Ok(())
}

/// A conversation with reports waiting for a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub conversation: String,
    /// When its first waiting report came.
    pub since_ms: i64,
    /// When its latest one came.
    pub last_ms: i64,
}

/// Which waiting conversation to wake now, if any: one quiet for
/// [`QUIET_MS`], or waiting [`MOST_MS`]; `recent` is the turns started on
/// its own in the last hour.
pub fn due(waiting: &[Waiting], recent: usize, now_ms: i64) -> Option<String> {
    if recent >= PER_HOUR {
        return None;
    }
    waiting
        .iter()
        .find(|w| now_ms - w.last_ms >= QUIET_MS || now_ms - w.since_ms >= MOST_MS)
        .map(|w| w.conversation.clone())
}

fn waiting(conn: &Connection) -> Result<Vec<Waiting>, RpcError> {
    let mut stmt = conn
        .prepare("SELECT conversation, since_ms, last_ms FROM overseer_wake ORDER BY since_ms")?;
    let rows = stmt.query_map([], |r| {
        Ok(Waiting {
            conversation: r.get(0)?,
            since_ms: r.get(1)?,
            last_ms: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn recent(conn: &Connection, now_ms: i64) -> Result<usize, RpcError> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM overseer_wakes WHERE at_ms > ?1",
        [now_ms - HOUR_MS],
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

/// Start the turn that is due, if one is. Answers the conversation woken.
pub fn tick(kernel: &Kernel, live: &Live) -> Result<Option<String>, RpcError> {
    let now = kernel::now_ms();
    let picked = kernel.write(|w| {
        if !willing(w.conn())? {
            w.conn().execute("DELETE FROM overseer_wake", [])?;
            return Ok(None);
        }
        let Some(id) = due(&waiting(w.conn())?, recent(w.conn(), now)?, now) else {
            return Ok(None);
        };
        let state = store::get(w.conn(), &id)?.map(|c| c.state);
        let busy = state.is_some_and(TalkState::busy);
        if !busy {
            super::flag_api::drop_answered(w.conn(), &id)?;
        }
        // Out of usage counts the same: a wake would only fail again.
        let signed_out =
            store::get(w.conn(), &id)?.is_some_and(|c| c.signed_out || c.out_of_usage.is_some());
        match state {
            _ if busy => Ok(None),
            // Waking an agent that cannot sign in only fails again.
            _ if signed_out => {
                delivered(w.conn(), &id)?;
                Ok(None)
            }
            Some(TalkState::Ended) | None => {
                delivered(w.conn(), &id)?;
                Ok(None)
            }
            Some(_) if !super::flag_api::untold(w.conn(), &id)? => {
                delivered(w.conn(), &id)?;
                Ok(None)
            }
            Some(_) => {
                w.conn()
                    .execute("INSERT INTO overseer_wakes (at_ms) VALUES (?1)", [now])?;
                w.conn().execute(
                    "DELETE FROM overseer_wakes WHERE at_ms <= ?1",
                    [now - HOUR_MS],
                )?;
                Ok(Some(id))
            }
        }
    })?;
    if let Some(id) = &picked {
        live.wake(kernel, id)?;
    }
    Ok(picked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_settle_into_one_turn_and_turns_are_capped_per_hour() {
        let at = |since_ms, last_ms| {
            vec![Waiting {
                conversation: "o-1".into(),
                since_ms,
                last_ms,
            }]
        };
        let one = Some("o-1".to_owned());
        assert_eq!(due(&at(1_000, 1_000), 0, 1_000 + QUIET_MS - 1), None);
        assert_eq!(due(&at(1_000, 1_000), 0, 1_000 + QUIET_MS), one);
        // Each new report restarts the quiet window...
        let burst = at(1_000, 8_000);
        assert_eq!(due(&burst, 0, 1_000 + QUIET_MS), None, "still coming");
        assert_eq!(due(&burst, 0, 8_000 + QUIET_MS), one);
        // ...but never past the longest wait.
        assert_eq!(due(&at(0, MOST_MS - 1), 0, MOST_MS), one);
        assert_eq!(due(&at(0, 0), PER_HOUR, 10_000_000), None, "capped");
        assert_eq!(due(&[], 0, 10_000_000), None, "nothing new");
    }
}
