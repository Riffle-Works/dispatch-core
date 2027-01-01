//! When the core starts again: Overseer turns whose host is gone. A turn is
//! hosted by `overseer-host` in a held terminal, which outlives the core; a
//! conversation left `thinking` or `waiting` with no such terminal running
//! (its holder was lost, or the last core died before recording it) would
//! never hear from it again. Its turn ends and the conversation goes on
//! where it was: the next turn resumes its agent's session, told only that
//! Dispatch restarted.

use kernel::rpc::RpcError;
use kernel::{Kernel, Write};
use messages::Mail;
use rusqlite::Connection;
use terminals::store::State;

use super::live::{Live, end_turn, save, say, set_waiting};
use super::store::{self, Conversation, TalkState};

/// What the resumed agent is told, as Dispatch's own line.
pub const RESTARTED: &str = runner::recover::RESTARTED;

/// The key of a conversation's restart line: one per lost turn.
const KEY: &str = "restarted";

/// Whether `c`'s turn waits on a host that is gone: a turn runs, and its
/// terminal (`terminal`, as the store has it) is missing or ended.
pub fn host_gone(c: &Conversation, terminal: Option<State>) -> bool {
    c.state.busy() && !matches!(terminal, Some(State::Starting | State::Live))
}

/// End `c`'s lost turn inside `w` and leave Dispatch's restart line for
/// its next one, which goes on where it was.
pub fn resume_in(w: &mut Write<'_>, c: &mut Conversation) -> Result<(), RpcError> {
    let key = format!("{KEY}:{}:{}", c.session.as_deref().unwrap_or("-"), c.turns);
    end_turn(c);
    say(w, &c.id, Some(&key), "notice", RESTARTED, false)?;
    save(w, c)
}

/// The conversations whose restart line waits for a turn: idle, with it
/// not yet delivered.
fn due(conn: &Connection) -> Result<Vec<String>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT conversation FROM overseer_lines
         WHERE delivered = 0 AND key LIKE ?1",
    )?;
    let ids: Vec<String> = stmt
        .query_map([format!("{KEY}:%")], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for id in ids {
        if store::get(conn, &id)?.is_some_and(|c| c.state == TalkState::Idle) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Every turn whose host is gone ends, to go on in a new one.
pub fn orphans(kernel: &Kernel) -> Result<Vec<String>, RpcError> {
    kernel.write(|w| {
        let mut ended = Vec::new();
        for mut c in store::list(w.conn())? {
            let terminal = match &c.session {
                Some(t) => terminals::store::get(w.conn(), t)?.map(|t| t.state),
                None => None,
            };
            if !host_gone(&c, terminal) {
                continue;
            }
            resume_in(w, &mut c)?;
            ended.push(c.id);
        }
        Ok(ended)
    })
}

/// Start the turn of each conversation whose restart line waits. Answers
/// the ids started.
pub fn resume_due(kernel: &Kernel, live: &Live) -> Result<Vec<String>, RpcError> {
    let due = kernel.read(due)?;
    for id in &due {
        live.start_turn(kernel, id)?;
    }
    Ok(due)
}

/// Withdraw the gates running turns wait on for a tool that only reads: an
/// older core asked, this one does not. The turn goes on. Answers how many.
pub fn release_reads(kernel: &Kernel, mail: &Mail) -> Result<usize, RpcError> {
    kernel.write(|w| {
        let mut released = 0;
        for c in store::list(w.conn())? {
            let Some(gate) = &c.waiting_on else {
                continue;
            };
            let Some(asked) = messages::store::get_message(w.conn(), gate)? else {
                continue;
            };
            let read = (asked.data.as_ref())
                .and_then(|d| d["tool"].as_str())
                .is_some_and(super::decide::reads);
            if !read || messages::store::answer_to(w.conn(), gate)?.is_some() {
                continue;
            }
            mail.withdraw_allowed(w, &asked, "reading needs no one's yes")?;
            set_waiting(w, &c.id, None)?;
            released += 1;
        }
        Ok(released)
    })
}
