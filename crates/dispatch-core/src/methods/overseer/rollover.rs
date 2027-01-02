//! What ends when an agent's context is compacted or replaced, and what it
//! hears again of the conversation: the grants that ended, which are all
//! the person is told, and the latest lines. Values in, values out, but for
//! reading the grants.

use kernel::rpc::RpcError;
use rusqlite::Connection;

use super::history::{line_said, width};
use super::policy::{self, Kind, Mode};
use super::scope::Scope;
use super::store::{Conversation, Line};
use super::words::one_line;

/// The context window of a model whose agent has not said how large it is:
/// the smallest of those the Overseer runs on.
const UNKNOWN_WINDOW: u64 = 200_000;
/// How much of what an agent is told again its latest lines may fill.
pub const RECAP_CHARS: usize = 24_000;

/// Whether Codex compacts `c` before its next turn: at three quarters of its
/// window. Left to itself it compacts inside a turn, where what Dispatch
/// tells it comes too late for that turn. Claude Code needs no such help.
pub fn compacts_first(c: &Conversation) -> bool {
    let window = c.context_window.filter(|w| *w > 0);
    c.agent == "codex"
        && c.agent_session.is_some()
        && c.context_tokens >= window.unwrap_or(UNKNOWN_WINDOW) / 4 * 3
}

/// The latest lines between the person and the Overseer, each whole, as
/// many as fit in `room`, and whether that is every one. Lines the agent
/// has not heard are left to the turn that says them.
pub fn recap(lines: &[Line], room: usize) -> (String, bool) {
    let said: Vec<(u64, String)> = lines
        .iter()
        .filter(|l| l.delivered)
        .filter_map(|l| line_said(l).map(|s| (l.n, s)))
        .collect();
    let mut left = room;
    let mut all = true;
    let mut kept: Vec<String> = Vec::new();
    for (n, line) in said.iter().rev() {
        let size = width(line) + 1;
        if size <= left {
            left -= size;
            kept.push(line.clone());
            continue;
        }
        all = false;
        // Only a latest line longer than all the room is ever cut.
        if kept.is_empty() {
            let start: String = line.chars().take(room / 2).collect();
            let rest = line.chars().count() - start.chars().count();
            kept.push(format!(
                "{start}… ({rest} more characters: `overseer_history` with `from` {n} has them)"
            ));
        }
        break;
    }
    kept.reverse();
    let earlier = said.len() - kept.len();
    let mut out = vec!["The latest messages here, whole:".to_owned()];
    if earlier > 0 {
        out.push(format!(
            "({earlier} earlier ones are in `overseer_history`.)"
        ));
    }
    out.extend(kept);
    (out.join("\n"), all)
}

/// What the Overseer does under a grant of `kind`, in plain words; `None`
/// for one that always asks, grant or not.
fn does(kind: &str) -> Option<String> {
    Some(
        match kind {
            "merge" | "land" | "release" | super::milestone_act::KIND | super::move_act::KIND => {
                return None;
            }
            "requeue" => "requeues a task",
            "reassign" => "reassigns a task",
            "split" => "splits, creates or edits a task",
            "dispatch" => "starts a run",
            "create-task" => "creates a task",
            "create-plan" => "creates a plan",
            "edit-task" => "edits a task",
            "message-run" => "writes to a run",
            "send-as-person" => "sends a message as you",
            "send-back" => "sends work back",
            "clean-worktrees" => "cleans worktrees",
            super::add_api::KIND => "adds a project",
            "approach" => "plans or starts work",
            other => return Some(format!("makes a {} decision", one_line(other, 40))),
        }
        .to_owned(),
    )
}

/// Whether the policy has `kind` ask when no grant covers it, for a
/// conversation managing `scope`.
fn asks(conn: &Connection, kind: &str, scope: &Scope) -> Result<bool, RpcError> {
    let project = scope
        .workspace()
        .or_else(|| scope.container().map(|(_, t)| t.project.as_str()));
    let at = project.map_or(policy::Scope::Main, |p| policy::Scope::Workspace {
        project: p.to_owned(),
    });
    let Some(decision) = Kind::parse(kind).or_else(|| policy::of_action(kind)) else {
        return Ok(true);
    };
    // A standing grant of the whole kind of decision still covers it.
    Ok(policy::mode(conn, decision, &at)? != Mode::Decide
        && !super::grants::granted(conn, decision.name(), "")?)
}

/// End the grants made in `c`, and the tools `approved` for its session.
/// Answers what the Overseer will now ask about again, in plain words.
pub fn end_grants(
    conn: &Connection,
    c: &Conversation,
    approved: &[String],
) -> Result<Vec<String>, RpcError> {
    let live: Vec<String> = conn
        .prepare(
            "SELECT kind FROM overseer_grants WHERE conversation = ?1 AND until_ms > ?2
             ORDER BY kind",
        )?
        .query_map((&c.id, kernel::now_ms()), |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    conn.execute(
        "DELETE FROM overseer_grants WHERE conversation = ?1",
        [&c.id],
    )?;
    let mut again = Vec::new();
    for kind in &live {
        if let Some(does) = does(kind)
            && asks(conn, kind, &c.scope)?
        {
            again.push(does);
        }
    }
    again.extend(approved.iter().map(|tool| {
        let name = tool.strip_prefix("mcp__").unwrap_or(tool);
        format!("uses {}", one_line(&name.replace("__", " "), 60))
    }));
    Ok(again)
}

/// What the Overseer may do now without asking, for an agent told where
/// things stand: the standing grants, since those made in a conversation end
/// with its context.
pub fn in_force(conn: &Connection) -> Result<String, RpcError> {
    let now = kernel::now_ms();
    let live: Vec<(String, i64)> = conn
        .prepare(
            "SELECT kind, until_ms FROM overseer_grants
             WHERE conversation IS NULL AND until_ms > ?1 ORDER BY kind",
        )?
        .query_map([now], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let said: Vec<String> = live
        .iter()
        .filter_map(|(kind, until)| {
            let minutes = (until - now) / 60_000 + 1;
            does(kind).map(|d| format!("- {d}: for {minutes} more minutes"))
        })
        .collect();
    Ok(if said.is_empty() {
        "Grants in force: none. Any made earlier here have ended.".to_owned()
    } else {
        format!(
            "Grants in force; any others made earlier here have ended:\n{}",
            said.join("\n")
        )
    })
}

/// What the person is told of grants that ended; nothing when none did.
pub fn notice(again: &[String]) -> Option<String> {
    let list = match again {
        [] => return None,
        [one] => one.clone(),
        [first @ .., last] => format!("{} or {last}", first.join(", ")),
    };
    Some(format!("The Overseer will ask you again before it {list}."))
}

#[cfg(test)]
#[path = "rollover_tests.rs"]
mod tests;
