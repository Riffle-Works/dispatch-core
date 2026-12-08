//! `mention.parse` and `mention.backlinks` (F2): what a text names, and
//! where a task, person or doc is mentioned.

use home::mentions::{self, Backlink, Mention, Target};
use home::people;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::methods::task::board::Board;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ParseParams {
    /// Markdown. Code spans and fenced blocks mention nothing.
    text: String,
    /// A project whose people `@handle`s are checked against.
    project: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Found {
    mention: Mention,
    /// For a person: whether they are one of the project's people.
    #[serde(skip_serializing_if = "Option::is_none")]
    known: Option<bool>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Parsed {
    mentions: Vec<Found>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BacklinkParams {
    project: String,
    /// A task id (`t-…`), key (`DIS-123`), person (`@handle`) or doc
    /// (`doc:<slug>`).
    target: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Link {
    #[serde(flatten)]
    link: Backlink,
    /// The mentioning task's title.
    title: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Backlinks {
    /// Where the target is mentioned: task bodies and titles, and comments.
    backlinks: Vec<Link>,
}

fn parse(board: &Board, ctx: &Ctx<'_>, p: &ParseParams) -> Result<Parsed, RpcError> {
    if p.text.len() > 4 * home::comments::MAX_BODY {
        return Err(RpcError::invalid_params(format!(
            "a text to parse is at most {} bytes",
            4 * home::comments::MAX_BODY
        )));
    }
    let found = mentions::parse(&p.text);
    let Some(key) = &p.project else {
        return Ok(Parsed {
            mentions: found
                .into_iter()
                .map(|mention| Found {
                    mention,
                    known: None,
                })
                .collect(),
        });
    };
    let project = Board::project_to_read(ctx, key)?;
    ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            Ok(Parsed {
                mentions: found
                    .into_iter()
                    .map(|mention| {
                        let known = match &mention {
                            Mention::Person(h) => Some(people::find(state, h).is_some()),
                            _ => None,
                        };
                        Found { mention, known }
                    })
                    .collect(),
            })
        })
    })
}

fn backlinks(board: &Board, ctx: &Ctx<'_>, p: &BacklinkParams) -> Result<Backlinks, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    let named = mentions::parse(p.target.trim()).into_iter().next();
    ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            let target = match named {
                Some(Mention::Person(h)) => Target::Person(h),
                Some(Mention::Doc(d)) => Target::Doc(d),
                Some(Mention::Task(id)) => {
                    let task = state.live(&id).ok_or_else(|| {
                        RpcError::not_found(format!("no task `{id}` in `{}`", project.name))
                    })?;
                    let number = task.value("number").and_then(serde_json::Value::as_u64);
                    Target::Task { id, number }
                }
                Some(Mention::Key { number, .. }) => {
                    let id = state
                        .tasks
                        .iter()
                        .find(|(_, t)| {
                            !t.removed
                                && t.value("number").and_then(serde_json::Value::as_u64)
                                    == Some(number)
                        })
                        .map(|(id, _)| id.clone())
                        .ok_or_else(|| {
                            RpcError::not_found(format!(
                                "no task numbered {number} in `{}`",
                                project.name
                            ))
                        })?;
                    Target::Task {
                        id,
                        number: Some(number),
                    }
                }
                None => {
                    return Err(RpcError::invalid_params(format!(
                        "`{}` names no task, person or doc: try `t-…`, `DIS-123`, `@handle` \
                         or `doc:<slug>`",
                        p.target
                    )));
                }
            };
            let backlinks = mentions::backlinks(state, &target)
                .into_iter()
                .map(|link| Link {
                    title: state
                        .live(&link.task)
                        .and_then(|t| t.value("title"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    link,
                })
                .collect();
            Ok(Backlinks { backlinks })
        })
    })
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "mention.parse",
            "What a Markdown text mentions: people (`@handle`), tasks (`t-…`, `DIS-123`) \
             and docs (`doc:<slug>`). Code mentions nothing.",
            move |ctx, p: ParseParams| parse(&b, ctx, &p),
        )
        .access(Access::Session)
        .positional(&["text"]),
    );
    let b = board.clone();
    table.add(
        method(
            "mention.backlinks",
            "Where a task, person or doc is mentioned in a project: task bodies, titles \
             and comments.",
            move |ctx, p: BacklinkParams| backlinks(&b, ctx, &p),
        )
        .access(Access::Session)
        .positional(&["target"])
        .cli_fills(&["project"])
        .render(|v| {
            let list = v["backlinks"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            if list.is_empty() {
                return "mentioned nowhere".into();
            }
            list.iter()
                .map(|l| {
                    let at = l["comment"]
                        .as_str()
                        .map(|c| format!(" ({c})"))
                        .unwrap_or_default();
                    format!(
                        "- {} {}{at}",
                        l["task"].as_str().unwrap_or(""),
                        l["title"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        }),
    );
}
