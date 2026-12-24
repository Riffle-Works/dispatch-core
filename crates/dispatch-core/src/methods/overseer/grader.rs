//! Who grades a teammate's ask for the Overseer (`team::connection`): the
//! same agent, model and sign-in as the Main Overseer, but never its
//! conversation. A stranger's words must not reach an agent that can act.

use std::collections::BTreeMap;

use kernel::rpc::RpcError;
use rusqlite::Connection;

use super::grants::willing;
use super::scope::{self, Scope};
use super::store;

/// The program a grade runs, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grader {
    pub program: String,
    pub env: BTreeMap<String, String>,
    pub model: Option<String>,
}

/// The grader, or why the Overseer cannot grade now, in words for the
/// person. Only Claude Code can be started with no tools at all, so a
/// person whose Overseer is another agent is asked instead.
pub fn pick(conn: &Connection) -> Result<Result<Grader, &'static str>, RpcError> {
    if !willing(conn)? {
        return Ok(Err("Your Overseer is off, so this comes to you."));
    }
    let Some(main) = scope::of_scope(conn, &Scope::Main)? else {
        return Ok(Ok(Grader {
            program: "claude".into(),
            env: BTreeMap::new(),
            model: None,
        }));
    };
    if main.agent != "claude" {
        return Ok(Err(
            "Only an Overseer that runs on Claude can grade asks, so this comes to you.",
        ));
    }
    if main.signed_out {
        return Ok(Err("Your Overseer needs signing in, so this comes to you."));
    }
    if main.out_of_usage.is_some() {
        return Ok(Err("Your Overseer is out of usage, so this comes to you."));
    }
    let spec = store::spec(conn, &main.id)?;
    Ok(Ok(Grader {
        program: spec.program.unwrap_or_else(|| "claude".into()),
        env: spec.env,
        model: main.model,
    }))
}
