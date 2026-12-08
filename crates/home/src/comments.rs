//! Comment threads (F1) and reactions (F3), as the `comment` and
//! `reaction` collections' pure rules.
//!
//! A comment is on one task, by its author (the command's actor), and is
//! either a thread's root or a reply to one: a reply to a reply joins its
//! root's thread, as in Linear. Only the author edits or deletes it. An
//! edit replaces the body and the log keeps the old text; a delete clears
//! the body and keeps the comment, so its thread stays whole. A thread is
//! resolved at its root, by anyone.
//!
//! Ops: `{"op":"add","task","body","replyTo"?}`, `{"op":"edit","body"}`,
//! `{"op":"delete"}`, `{"op":"resolve","resolved"}`.
//!
//! Owned by lane F (F1, F3) of `docs/plans/2026-12-06-linear-parity.md`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::collection::{At, Change, Item, Kind, Refuse};
use crate::rules::Board;

/// The kind holding comments.
pub const COMMENT: &str = "comment";

pub const KINDS: &[Kind] = &[
    Kind {
        name: COMMENT,
        lane: "F",
        decide,
    },
    Kind {
        name: REACTION,
        lane: "F",
        decide: decide_reaction,
    },
];

/// The longest body a comment holds, in bytes.
pub const MAX_BODY: usize = 64 * 1024;

/// One comment, as the line holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub task: String,
    /// Markdown; empty once deleted.
    pub body: String,
    /// Who wrote it: the actor that added it.
    pub author: String,
    /// The root of the thread it replies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// On a root: the thread is resolved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolved: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Op {
    #[serde(rename_all = "camelCase")]
    Add {
        task: String,
        body: String,
        #[serde(default)]
        reply_to: Option<String>,
    },
    Edit {
        body: String,
    },
    Delete,
    Resolve {
        resolved: bool,
    },
}

/// A comment and its place on the line.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    #[serde(flatten)]
    pub comment: Comment,
    pub created_ms: i64,
    pub updated_ms: i64,
}

/// A root comment and its replies, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Thread {
    pub root: Entry,
    pub replies: Vec<Entry>,
}

fn parse(value: &Value) -> Option<Comment> {
    serde_json::from_value(value.clone()).ok()
}

/// The comment `id` on the board, if it is there.
pub fn get(board: &Board, id: &str) -> Option<Comment> {
    let item = board.collections.get(COMMENT)?.get(id)?;
    (!item.removed).then(|| parse(&item.value)).flatten()
}

/// A task's comments as threads, oldest first.
pub fn threads(board: &Board, task: &str) -> Vec<Thread> {
    let mut all: Vec<Entry> = board
        .collections
        .get(COMMENT)
        .into_iter()
        .flatten()
        .filter(|(_, item)| !item.removed)
        .filter_map(|(id, item)| {
            let comment = parse(&item.value).filter(|c| c.task == task)?;
            Some(Entry {
                id: id.clone(),
                comment,
                created_ms: item.created_ms,
                updated_ms: item.updated_ms,
            })
        })
        .collect();
    all.sort_by(|a, b| (a.created_ms, &a.id).cmp(&(b.created_ms, &b.id)));
    let (roots, replies): (Vec<Entry>, Vec<Entry>) =
        all.into_iter().partition(|e| e.comment.reply_to.is_none());
    roots
        .into_iter()
        .map(|root| Thread {
            replies: replies
                .iter()
                .filter(|r| r.comment.reply_to.as_deref() == Some(root.id.as_str()))
                .cloned()
                .collect(),
            root,
        })
        .collect()
}

fn body(text: &str) -> Result<String, Refuse> {
    if text.trim().is_empty() {
        return Err(Refuse::invalid("a comment says something"));
    }
    if text.len() > MAX_BODY {
        return Err(Refuse::invalid(format!(
            "a comment is at most {MAX_BODY} bytes"
        )));
    }
    Ok(text.to_owned())
}

fn decide(at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    let op: Op = serde_json::from_value(op.clone())
        .map_err(|e| Refuse::invalid(format!("not a comment op: {e}")))?;
    let actor = at.stamp.actor.as_str();
    let held = current.and_then(|item| parse(&item.value));
    let next = match (op, held) {
        (Op::Add { .. }, Some(_)) => {
            return Err(Refuse::conflict(format!("comment `{}` exists", at.id)));
        }
        (
            Op::Add {
                task,
                body: text,
                reply_to,
            },
            None,
        ) => {
            if at.board.live(&task).is_none() {
                return Err(Refuse::not_found(format!("no task `{task}`")));
            }
            let reply_to = match reply_to {
                None => None,
                Some(to) => {
                    let parent = get(at.board, &to)
                        .ok_or_else(|| Refuse::not_found(format!("no comment `{to}`")))?;
                    if parent.task != task {
                        return Err(Refuse::invalid("a reply is on its thread's task"));
                    }
                    if parent.deleted {
                        return Err(Refuse::conflict(format!("comment `{to}` was deleted")));
                    }
                    Some(parent.reply_to.unwrap_or(to))
                }
            };
            Comment {
                task,
                body: body(&text)?,
                author: actor.to_owned(),
                reply_to,
                edited: false,
                deleted: false,
                resolved: false,
            }
        }
        (_, None) => return Err(Refuse::not_found(format!("no comment `{}`", at.id))),
        (Op::Edit { .. } | Op::Delete, Some(c)) if c.author != actor => {
            return Err(Refuse::conflict(format!(
                "only its author, `{}`, edits or deletes a comment",
                c.author
            )));
        }
        (Op::Edit { .. }, Some(c)) if c.deleted => {
            return Err(Refuse::conflict("a deleted comment takes no edits"));
        }
        (Op::Edit { body: text }, Some(c)) => {
            let text = body(&text)?;
            if text == c.body {
                return Ok(Change::Unchanged);
            }
            Comment {
                body: text,
                edited: true,
                ..c
            }
        }
        (Op::Delete, Some(c)) => Comment {
            body: String::new(),
            deleted: true,
            ..c
        },
        (Op::Resolve { .. }, Some(c)) if c.reply_to.is_some() => {
            return Err(Refuse::invalid("a thread is resolved at its root comment"));
        }
        (Op::Resolve { resolved }, Some(c)) => Comment { resolved, ..c },
    };
    let value = serde_json::to_value(&next).map_err(|e| Refuse::invalid(e.to_string()))?;
    if current.is_some_and(|item| item.value == value) {
        return Ok(Change::Unchanged);
    }
    Ok(Change::Put(value))
}

/// The kind holding reactions (F3): one item per thing reacted to, named
/// `task:<id>`, `comment:<id>` or `update:<id>`.
pub const REACTION: &str = "reaction";

/// Who reacted with what: each emoji to its actors, sorted.
pub type Reactions = std::collections::BTreeMap<String, Vec<String>>;

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum ReactionOp {
    /// Add the actor's reaction, or take it away if they had it.
    Toggle { emoji: String },
}

/// The reactions on `target` (`task:<id>`, `comment:<id>`, `update:<id>`).
pub fn reactions(board: &Board, target: &str) -> Reactions {
    board
        .collections
        .get(REACTION)
        .and_then(|items| items.get(target))
        .filter(|item| !item.removed)
        .and_then(|item| serde_json::from_value(item.value["reactions"].clone()).ok())
        .unwrap_or_default()
}

fn target_exists(board: &Board, target: &str) -> Result<(), Refuse> {
    let missing = || Refuse::not_found(format!("nothing to react to at `{target}`"));
    match target.split_once(':') {
        Some(("task", id)) => board.live(id).map(|_| ()).ok_or_else(missing),
        Some(("comment", id)) => get(board, id)
            .filter(|c| !c.deleted)
            .map(|_| ())
            .ok_or_else(missing),
        Some(("update", id)) => board
            .collections
            .get("update")
            .and_then(|items| items.get(id))
            .filter(|item| !item.removed)
            .map(|_| ())
            .ok_or_else(missing),
        _ => Err(Refuse::invalid(
            "a reaction is on `task:<id>`, `comment:<id>` or `update:<id>`",
        )),
    }
}

fn decide_reaction(at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    let ReactionOp::Toggle { emoji } = serde_json::from_value(op.clone())
        .map_err(|e| Refuse::invalid(format!("not a reaction op: {e}")))?;
    if emoji.is_empty()
        || emoji.len() > 32
        || emoji.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(Refuse::invalid(
            "an emoji is one short token: no spaces, at most 32 bytes",
        ));
    }
    target_exists(at.board, at.id)?;
    let mut held: Reactions = current
        .and_then(|item| serde_json::from_value(item.value["reactions"].clone()).ok())
        .unwrap_or_default();
    let actor = at.stamp.actor.clone();
    let who = held.entry(emoji.clone()).or_default();
    if let Some(i) = who.iter().position(|a| *a == actor) {
        who.remove(i);
    } else {
        who.push(actor);
        who.sort();
    }
    if who.is_empty() {
        held.remove(&emoji);
    }
    Ok(Change::Put(serde_json::json!({ "reactions": held })))
}
