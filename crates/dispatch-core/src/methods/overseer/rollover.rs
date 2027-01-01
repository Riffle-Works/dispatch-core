//! Rolling a conversation over to a fresh agent session: when its context
//! is full enough, which grants that ends, and the recap the fresh session
//! starts from. It is routine, so the person is told only of grants that
//! ended. Values in, values out, but for reading the grants.

use kernel::rpc::RpcError;
use rusqlite::Connection;

use super::policy::{self, Kind, Mode};
use super::scope::Scope;
use super::store::{Conversation, Line};
use super::talk::said_with_files;
use super::words::one_line;

/// The context window of a model whose agent has not said how large it is:
/// the smallest of those the Overseer runs on.
const UNKNOWN_WINDOW: u64 = 200_000;
/// How much of a recap its lines may fill, in characters.
const RECAP_CHARS: usize = 24_000;

/// How full a context may be before the next turn starts a fresh session:
/// three quarters of the window its agent reported. The rest is room for
/// that turn, and keeps clear of where the agents compact on their own.
pub fn limit(window: Option<u64>) -> u64 {
    window.filter(|w| *w > 0).unwrap_or(UNKNOWN_WINDOW) / 4 * 3
}

/// Whether `c` starts a fresh agent session before its next turn.
pub fn due(c: &Conversation) -> bool {
    c.context_tokens >= limit(c.context_window)
}

/// What a fresh session starts from: what is still `open` (see `threads`),
/// then the latest lines between the person and the Overseer, each whole,
/// as many as fit. Lines the agent has not heard come after it, in the
/// turn's own words.
pub fn recap(lines: &[Line], open: &str) -> String {
    let said: Vec<String> = lines
        .iter()
        .filter(|l| l.delivered)
        .filter_map(|l| match l.role.as_str() {
            "user" => Some(format!("Person: {}", said_with_files(l))),
            "assistant" => Some(format!("You: {}", l.text)),
            _ => None,
        })
        .collect();
    let mut room = RECAP_CHARS;
    let mut kept: Vec<String> = Vec::new();
    for line in said.iter().rev() {
        let size = line.chars().count();
        if size <= room {
            room -= size;
            kept.push(line.clone());
            continue;
        }
        // Only a latest line longer than the whole recap is ever cut.
        if kept.is_empty() {
            let start: String = line.chars().take(RECAP_CHARS).collect();
            let rest = size - RECAP_CHARS;
            kept.push(format!("{start}… ({rest} more characters left out)"));
        }
        break;
    }
    kept.reverse();
    let mut out = vec![
        "This conversation continues from an earlier session whose context filled up. Go on \
         as before; your person need not hear of it."
            .to_owned(),
    ];
    if !open.is_empty() {
        out.push(open.to_owned());
    }
    out.push("Its most recent lines:".to_owned());
    let earlier = said.len() - kept.len();
    if earlier > 0 {
        out.push(format!("({earlier} earlier lines are left out.)"));
    }
    out.extend(kept);
    out.join("\n")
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
