//! An agent's context being compacted: it goes on in the same session, from
//! its own summary and what Dispatch keeps (`state`). Grants end with the
//! old context. It is routine, so it goes in the core's log, and the person
//! is told only of grants that ended.

use std::collections::BTreeSet;
use std::sync::{Arc, PoisonError};

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::{Kernel, Write};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::live::{Live, save, say};
use super::store::{self, Conversation};
use super::{role, rollover, state};

/// What one compaction's agent is told, and which parts it has asked for.
#[derive(Debug)]
pub struct Told {
    /// The terminal whose agent it is.
    terminal: String,
    parts: Vec<String>,
    served: BTreeSet<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CompactedParams {
    /// Which part, from 1; all of it when left out.
    part: Option<usize>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Kept {
    /// What the agent is told; none past the last part.
    text: Option<String>,
}

/// The conversation the calling host runs, in a turn or waiting with its
/// agent between two (an idle agent may compact too).
fn bound(ctx: &Ctx<'_>) -> Result<(String, Conversation), RpcError> {
    let refused = || RpcError::invalid_params("only an Overseer's own session calls this");
    let n = ctx.caller.session_row().ok_or_else(refused)?;
    ctx.kernel.read(|conn| {
        let me = role::session_id(conn, n)?.ok_or_else(refused)?;
        let id = store::conversation_of(conn, &me)?.ok_or_else(refused)?;
        let c = store::find(conn, &id)?;
        if c.session.as_deref().is_some_and(|s| s != me) {
            return Err(refused());
        }
        Ok((me, c))
    })
}

/// End what was granted in the old context, and say so if anything was.
/// Answers what will be asked about again.
pub fn end_grants(w: &mut Write<'_>, c: &Conversation) -> Result<Vec<String>, RpcError> {
    let mut spec = store::spec(w.conn(), &c.id)?;
    let approved = std::mem::take(&mut spec.approved);
    store::save_spec(w.conn(), &c.id, &spec)?;
    let again = rollover::end_grants(w.conn(), c, &approved)?;
    if let Some(text) = rollover::notice(&again) {
        say(w, &c.id, None, "notice", &text, true)?;
    }
    Ok(again)
}

/// What Dispatch keeps, for an agent that has just compacted. Its hooks ask
/// for the parts at once: the first to come reads them, so all are of one
/// moment.
fn kept(live: &Live, ctx: &Ctx<'_>, part: Option<usize>) -> Result<Kept, RpcError> {
    let (terminal, c) = bound(ctx)?;
    let mut told = live.told.lock().unwrap_or_else(PoisonError::into_inner);
    if told.get(&c.id).is_none_or(|t| t.terminal != terminal) {
        ctx.kernel.write(|w| end_grants(w, &c).map(|_| ()))?;
        let text = state::read(ctx.kernel, live, &c.id)?.compacted();
        let parts = state::parts(&text);
        told.insert(
            c.id.clone(),
            Told {
                terminal,
                parts,
                served: BTreeSet::new(),
            },
        );
    }
    let Some(t) = told.get_mut(&c.id) else {
        return Ok(Kept { text: None });
    };
    let Some(part) = part else {
        t.served.extend(1..=t.parts.len());
        return Ok(Kept {
            text: Some(t.parts.join("\n")),
        });
    };
    let text = part.checked_sub(1).and_then(|i| t.parts.get(i)).cloned();
    if text.is_some() {
        t.served.insert(part);
    }
    Ok(Kept { text })
}

/// The agent of `id` compacted its context. When it did not ask for all that
/// Dispatch keeps, the next turn says it.
pub fn compacted(live: &Live, kernel: &Kernel, id: &str) -> Result<(), RpcError> {
    let told = live
        .told
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(id);
    let heard = told.is_some_and(|t| t.served.len() == t.parts.len());
    kernel.write(|w| {
        let mut c = store::find(w.conn(), id)?;
        end_grants(w, &c)?;
        let mut spec = store::spec(w.conn(), id)?;
        spec.replace = None;
        spec.restate |= !heard;
        store::save_spec(w.conn(), id, &spec)?;
        c.compactions += 1;
        crate::server::log(&format!(
            "overseer {id}: compacted, {} so far, from {} tokens; {}",
            c.compactions,
            c.context_tokens,
            if heard {
                "told what Dispatch keeps"
            } else {
                "the next turn says what Dispatch keeps"
            }
        ));
        c.context_tokens = 0;
        save(w, &mut c)
    })
}

/// The agent's session cannot go on, as `why` says: the next turn starts
/// another.
pub fn give_up(w: &mut Write<'_>, id: &str, why: &str) -> Result<(), RpcError> {
    let mut spec = store::spec(w.conn(), id)?;
    spec.replace = Some(why.to_owned());
    store::save_spec(w.conn(), id, &spec)
}

/// Whether a turn's error says its agent's session is gone or too full to go
/// on, so that only a new one can.
pub fn lost(error: &str) -> bool {
    let e = error.to_lowercase();
    [
        // Claude Code: the session's file is gone, or compacting did not help.
        "no conversation found with session id",
        "prompt is too long",
        // Codex: the same.
        "codex refused thread",
        "codex refused compact",
        "remote compact task",
        "ran out of room in the model's context window",
    ]
    .iter()
    .any(|w| e.contains(w))
}

pub fn register(table: &mut MethodTable, live: &Arc<Live>) {
    let l = live.clone();
    table.add(
        method(
            "overseer.compacted",
            "What an Overseer's agent is told again once its context was compacted: its \
             instructions, and where things stand.\n\nCalled by the Overseer's own session.",
            move |ctx, p: CompactedParams| kept(&l, ctx, p.part),
        )
        .access(Access::Session),
    );
}

#[cfg(test)]
mod tests {
    use super::lost;

    #[test]
    fn only_a_session_that_cannot_go_on_is_given_up() {
        for gone in [
            "No conversation found with session ID: 00000000",
            "Prompt is too long",
            "Codex refused Thread: no rollout found for thread id 01a2",
            "Error running remote compact task: boom",
        ] {
            assert!(lost(gone), "{gone}");
        }
        for other in ["API Error: 529 overloaded", "it reached its spend cap", ""] {
            assert!(!lost(other), "{other}");
        }
    }
}
