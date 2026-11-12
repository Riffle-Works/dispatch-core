//! The Overseer starting a turn on its own, to tell its person what came
//! in while nobody spoke. Kept cheap and bounded:
//!
//! - Only a new flag report (something waiting on the person) asks for
//!   one; care reports and Dispatch's notices wait for the person's line.
//! - Reports that arrive together share one turn: it starts once the
//!   first has waited [`SETTLE_MS`], with every report waiting by then.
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

/// How long the first new report waits for others before the turn.
pub const SETTLE_MS: i64 = 1_500;
/// The most turns the Overseer starts on its own in an hour.
pub const PER_HOUR: usize = 12;
const HOUR_MS: i64 = 3_600_000;

/// Note that `conversation` has a new report waiting for a turn.
pub fn pending(conn: &Connection, conversation: &str, now_ms: i64) -> Result<(), RpcError> {
    conn.execute(
        "INSERT OR IGNORE INTO overseer_wake (conversation, since_ms) VALUES (?1, ?2)",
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

/// Which waiting conversation to wake now, if any: `waiting` is each
/// conversation and since when its first report waits; `recent` the
/// turns started on its own in the last hour.
pub fn due(waiting: &[(String, i64)], recent: usize, now_ms: i64) -> Option<String> {
    if recent >= PER_HOUR {
        return None;
    }
    waiting
        .iter()
        .find(|(_, since)| now_ms - since >= SETTLE_MS)
        .map(|(c, _)| c.clone())
}

fn waiting(conn: &Connection) -> Result<Vec<(String, i64)>, RpcError> {
    let mut stmt =
        conn.prepare("SELECT conversation, since_ms FROM overseer_wake ORDER BY since_ms")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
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
        match state {
            Some(TalkState::Thinking) => Ok(None),
            Some(TalkState::Ended) | None => {
                delivered(w.conn(), &id)?;
                Ok(None)
            }
            Some(_) if !store::lines(w.conn(), &id)?.iter().any(|l| !l.delivered) => {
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
        let waiting = vec![("o-1".to_owned(), 1_000)];
        assert_eq!(due(&waiting, 0, 1_000 + SETTLE_MS - 1), None, "settling");
        assert_eq!(due(&waiting, 0, 1_000 + SETTLE_MS), Some("o-1".to_owned()));
        assert_eq!(due(&waiting, PER_HOUR, 10_000_000), None, "capped");
        assert_eq!(due(&[], 0, 10_000_000), None, "nothing new");
    }
}
