//! Agents that join through the MCP: `session.join`, `session.leave` and
//! `session.whoami`.
//!
//! A hand-driven agent's MCP process joins as a session named
//! `<client>-<sid>`, where `sid` comes from the agent's own session key
//! (`DISPATCH_SESSION_ID`, `CLAUDE_CODE_SESSION_ID`, …), so the same agent
//! session gets the same name back when it reconnects. The client is not
//! approved per session: anything that reaches the socket already has the
//! operator's tier (see the plan's notes).

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Sessions;
use crate::store::{self, Kind, New, Observed, Session};
use crate::tokens;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct JoinParams {
    /// The agent program, such as `claude-code` (from MCP `clientInfo`).
    client: String,
    /// The agent's own session key. The same key gets the same session back.
    /// Without one, every join is a new session.
    key: Option<String>,
    /// The agent's working folder.
    cwd: Option<String>,
}

/// What `session.join` answers.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Joined {
    pub session: Session,
    /// Present with `session.auth` to act as this session. Shown once.
    pub token: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// `claude Code!` → `claude-code`: lowercase, safe characters, at most 30.
pub fn client_name(raw: &str) -> String {
    let name: String = raw
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = name.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let name: String = name.chars().take(30).collect();
    if name.is_empty() {
        "agent".into()
    } else {
        name
    }
}

/// The session's name: `<client>-<first 6 hex of sha256(key)>`.
pub fn session_name(client: &str, key: &str) -> String {
    format!("{}-{}", client_name(client), &tokens::hash(key)[..6])
}

impl Sessions {
    fn join(&self, kernel: &kernel::Kernel, p: JoinParams) -> Result<Joined, RpcError> {
        let key = p
            .key
            .filter(|k| !k.trim().is_empty())
            .unwrap_or_else(|| kernel::random_hex(16));
        let id = session_name(&p.client, &key);
        let key_hash = tokens::hash(&key);
        let (token, token_hash) = tokens::mint();
        let session = kernel.write(|w| {
            if let Some(before) = self.reader.get(w.conn(), &id)? {
                store::set_observed(w.conn(), &id, None, kernel::now_ms())?;
                store::set_token_hash(w.conn(), &id, &token_hash)?;
                self.emit_changed(w, &id)?;
                if before.observed == Some(Observed::Ended) {
                    self.returned(w, &id)?;
                }
            } else {
                let new = New {
                    id: id.clone(),
                    client: Some(client_name(&p.client)),
                    key: Some(key_hash.clone()),
                    terminal: None,
                    cwd: p.cwd.clone(),
                };
                store::insert(w.conn(), Kind::Agent, &new, kernel::now_ms())?;
                store::set_token_hash(w.conn(), &id, &token_hash)?;
                self.emit_started(w, &id)?;
            }
            self.reader.find(w.conn(), &id)
        })?;
        self.touch(&session.id);
        Ok(Joined { session, token })
    }
}

pub(crate) fn register(table: &mut MethodTable, sessions: &Arc<Sessions>) {
    let join = sessions.clone();
    table.add(method(
        "session.join",
        "Join as an agent session; answers with its token.\n\n\
         `dispatch-core mcp` calls this for a hand-driven agent. The same `client` \
         and `key` give the same session back, ready again if it had ended.",
        move |ctx, p: JoinParams| join.join(ctx.kernel, p),
    ));
    let leave = sessions.clone();
    table.add(
        method(
            "session.leave",
            "End the calling session: the agent is done.",
            move |ctx, _: NoParams| {
                ctx.kernel.write(|w| {
                    let me = leave.target(w.conn(), ctx.caller, None)?;
                    store::set_status(w.conn(), &me.id, None)?;
                    store::set_observed(w.conn(), &me.id, Some(Observed::Ended), kernel::now_ms())?;
                    leave.emit_changed(w, &me.id)?;
                    leave.reader.find(w.conn(), &me.id)
                })
            },
        )
        .access(Access::Session),
    );
    let whoami = sessions.clone();
    table.add(
        method(
            "session.whoami",
            "Show the calling session.",
            move |ctx, _: NoParams| ctx.kernel.read(|c| whoami.target(c, ctx.caller, None)),
        )
        .access(Access::Session),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_the_client_and_six_hex_of_the_key() {
        assert_eq!(client_name("Claude Code"), "claude-code");
        assert_eq!(client_name("--x"), "x");
        assert_eq!(client_name("!!!"), "agent");
        let name = session_name("claude-code", "abc");
        assert!(name.starts_with("claude-code-") && name.len() == "claude-code-".len() + 6);
        assert_eq!(name, session_name("claude-code", "abc"), "stable");
        assert_ne!(name, session_name("claude-code", "abd"));
    }
}
