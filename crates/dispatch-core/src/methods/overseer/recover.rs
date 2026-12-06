//! When the core starts: Overseer turns whose host is gone. A turn is
//! hosted by `overseer-host` in a held terminal; a conversation left
//! `thinking` or `waiting` with no such terminal running (it ended, or the
//! last core died before recording it) would never hear from it again, so
//! its turn ends and it says why.

use kernel::Kernel;
use kernel::rpc::RpcError;
use terminals::store::State;

use super::live::{end_turn, save, say};
use super::store::{self, Conversation};

/// What a conversation whose turn was gone says.
pub const GONE: &str =
    "The Overseer's turn was stopped: its host was gone when the core started.";

/// Whether `c`'s turn waits on a host that is gone: a turn runs, and its
/// terminal (`terminal`, as the store has it) is missing or ended.
pub fn host_gone(c: &Conversation, terminal: Option<State>) -> bool {
    c.state.busy() && !matches!(terminal, Some(State::Starting | State::Live))
}

/// End every turn whose host is gone. Answers their conversations' ids.
pub fn orphans(kernel: &Kernel) -> Result<Vec<String>, RpcError> {
    kernel.write(|w| {
        let mut stopped = Vec::new();
        for mut c in store::list(w.conn())? {
            let terminal = match &c.session {
                Some(t) => terminals::store::get(w.conn(), t)?.map(|t| t.state),
                None => None,
            };
            if !host_gone(&c, terminal) {
                continue;
            }
            end_turn(&mut c);
            say(w, &c.id, None, "error", GONE, true)?;
            save(w, &mut c)?;
            stopped.push(c.id);
        }
        Ok(stopped)
    })
}
