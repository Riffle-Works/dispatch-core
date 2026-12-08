//! `comment.*` (F1): comments in threads on a task. Each is an item of the
//! `comment` collection; `home::comments` decides what each op may do.

use home::comments::{self, COMMENT, Thread};
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::methods::collection;
use crate::methods::project::Project;
use crate::methods::task::board::{Board, random_hex};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddParams {
    project: String,
    /// The task commented on.
    task: String,
    /// Markdown.
    body: String,
    /// The comment this replies to; a reply joins its root's thread.
    reply_to: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListParams {
    project: String,
    task: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EditParams {
    project: String,
    /// The comment.
    id: String,
    body: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IdParams {
    project: String,
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResolveParams {
    project: String,
    /// The thread's root comment.
    id: String,
    /// `false` reopens it. Defaults to `true`.
    resolved: Option<bool>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CommentView {
    project: String,
    id: String,
    #[serde(flatten)]
    comment: comments::Comment,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Threads {
    /// Root comments oldest first, each with its replies oldest first.
    threads: Vec<Thread>,
}

fn change(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    id: &str,
    op: Value,
) -> Result<CommentView, RpcError> {
    let item = collection::write(board, ctx, project, COMMENT, id, op)?;
    let comment = serde_json::from_value(item.value)
        .map_err(|e| RpcError::internal(format!("comment `{id}` reads back oddly: {e}")))?;
    Ok(CommentView {
        project: project.id.clone(),
        id: id.to_owned(),
        comment,
    })
}

/// Who may write here: anyone the access check lets change the project.
/// A session writes as itself, which `comments` records as the author.
fn add(board: &Board, ctx: &Ctx<'_>, p: &AddParams) -> Result<CommentView, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let id = format!("cm-{}", random_hex());
    change(
        board,
        ctx,
        &project,
        &id,
        json!({ "op": "add", "task": p.task, "body": p.body, "replyTo": p.reply_to }),
    )
}

fn list(board: &Board, ctx: &Ctx<'_>, p: &ListParams) -> Result<Threads, RpcError> {
    let project = Board::project_to_read(ctx, &p.project)?;
    ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            if state.live(&p.task).is_none() {
                return Err(RpcError::not_found(format!(
                    "no task `{}` in `{}`",
                    p.task, project.name
                )));
            }
            Ok(Threads {
                threads: comments::threads(state, &p.task),
            })
        })
    })
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "comment.add",
            "Comment on a task, or reply to a comment (the reply joins its root's thread).",
            move |ctx, p: AddParams| add(&b, ctx, &p),
        )
        .access(Access::Session)
        .positional(&["task", "body"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "comment.list",
            "A task's comments as threads: roots oldest first, each with its replies.",
            move |ctx, p: ListParams| list(&b, ctx, &p),
        )
        .access(Access::Session)
        .positional(&["task"])
        .cli_fills(&["project"])
        .render(render_threads),
    );
    let b = board.clone();
    table.add(
        method(
            "comment.edit",
            "Change your comment's text. The log keeps what it said before.",
            move |ctx, p: EditParams| {
                let project = Board::project(ctx, &p.project)?;
                change(
                    &b,
                    ctx,
                    &project,
                    &p.id,
                    json!({ "op": "edit", "body": p.body }),
                )
            },
        )
        .access(Access::Session)
        .positional(&["id", "body"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "comment.delete",
            "Delete your comment. Its replies stay, under an empty root.",
            move |ctx, p: IdParams| {
                let project = Board::project(ctx, &p.project)?;
                change(&b, ctx, &project, &p.id, json!({ "op": "delete" }))
            },
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(
        method(
            "comment.resolve",
            "Resolve a thread at its root comment, or reopen it with `resolved: false`.",
            move |ctx, p: ResolveParams| {
                let project = Board::project(ctx, &p.project)?;
                let resolved = p.resolved.unwrap_or(true);
                change(
                    &b,
                    ctx,
                    &project,
                    &p.id,
                    json!({ "op": "resolve", "resolved": resolved }),
                )
            },
        )
        .access(Access::Session)
        .positional(&["id"])
        .cli_fills(&["project"]),
    );
}

fn render_threads(v: &Value) -> String {
    let threads = v["threads"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if threads.is_empty() {
        return "no comments".into();
    }
    let line = |c: &Value, indent: &str| {
        let body = if c["deleted"] == true {
            "(deleted)"
        } else {
            c["body"].as_str().unwrap_or("")
        };
        format!(
            "{indent}{} {}: {body}",
            c["id"].as_str().unwrap_or(""),
            c["author"].as_str().unwrap_or("")
        )
    };
    let mut out = Vec::new();
    for t in threads {
        let resolved = if t["root"]["resolved"] == true {
            " [resolved]"
        } else {
            ""
        };
        out.push(format!("{}{resolved}", line(&t["root"], "- ")));
        for r in t["replies"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            out.push(line(r, "    "));
        }
    }
    out.join("\n")
}
