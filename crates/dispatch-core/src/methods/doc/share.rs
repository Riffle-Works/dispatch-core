//! Sharing a team doc to Linear: one Linear document, made on the Linear
//! project or issue of a task the doc is linked to, and remembered here so
//! a doc is shared once.
//!
//! Only a person shares (it publishes the doc to everyone who can see the
//! team in Linear), only a team doc, not archived, and not while an
//! agent's text in it waits for review. Later edits are not followed: the
//! Linear document is a copy as of the share.

use docs::Scope;
use integrate::workspace::{DocTarget, Workspace};
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::shelf;
use crate::methods::project::Project;
use crate::methods::sync::{connection, failed, linear_clients, shared_doc};
use crate::methods::task::board::Board;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ShareParams {
    project: String,
    /// The doc: its slug or id.
    doc: String,
}

/// A doc as shared to Linear.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Shared {
    pub doc: String,
    /// The Linear document.
    pub document: String,
    pub url: String,
    /// The task whose Linear issue or project holds it.
    pub task: String,
    pub notice: String,
}

/// What a doc shares: its id, title, body and the Linear target its
/// linked tasks give.
fn what(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    reference: &str,
) -> Result<(String, String, String, String, DocTarget), RpcError> {
    let links = shelf::read(board, ctx, project, Scope::Team, |lib| {
        let doc = lib.resolve(reference).ok_or_else(|| {
            RpcError::not_found(format!("no team doc `{reference}`"))
                .hint("Only team docs are shared; a personal doc stays yours.")
        })?;
        if doc.status == docs::Status::Archived {
            return Err(RpcError::conflict("an archived doc is not shared"));
        }
        let head = doc.head();
        if doc.carries(head.n) {
            return Err(RpcError::conflict(
                "an agent's text in this doc waits for review; mark it reviewed first",
            ));
        }
        let tasks: Vec<String> = doc
            .links
            .iter()
            .filter_map(|l| l.target.strip_prefix("task:").map(str::to_owned))
            .collect();
        Ok((doc.id.clone(), head.title.clone(), head.body.clone(), tasks))
    })?;
    let (id, title, body, tasks) = links;
    let target = board.read_replica(project, |log| {
        Ok(tasks.iter().find_map(|t| {
            let external = log.state().tasks.get(t)?.fields.get("external")?;
            let external = external.value.as_str()?;
            let target = if let Some(i) = external.strip_prefix("linear:") {
                DocTarget::Issue(i.to_owned())
            } else {
                DocTarget::Project(external.strip_prefix("linear-project:")?.to_owned())
            };
            Some((t.clone(), target))
        }))
    })?;
    let (task, target) = target.ok_or_else(|| {
        RpcError::conflict("none of the doc's tasks is in Linear")
            .hint("Link the doc to a task synced with a Linear issue or project first.")
    })?;
    Ok((id, title, body, task, target))
}

/// Share a doc through `linear`, once.
pub fn share_with(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    linear: &dyn Workspace,
    reference: &str,
) -> Result<Shared, RpcError> {
    let (doc, title, body, task, target) = what(board, ctx, project, reference)?;
    if let Some((document, url)) = ctx
        .kernel
        .read(|conn| shared_doc(conn, &project.id, &doc))?
    {
        return Err(
            RpcError::conflict(format!("this doc is already in Linear: {url}"))
                .hint(format!("Its Linear document is {document}.")),
        );
    }
    let made = linear
        .create_document(&title, &body, &target)
        .map_err(|e| failed(&e))?;
    ctx.kernel.write(|w| {
        crate::methods::sync::keep_shared_doc(
            w.conn(),
            &project.id,
            &doc,
            &made.id,
            &made.url,
            kernel::now_ms(),
        )
    })?;
    Ok(Shared {
        doc,
        document: made.id,
        url: made.url,
        task,
        notice: "The doc is now readable by everyone who can see that Linear team.".into(),
    })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    super::add(
        table,
        method(
            "doc.shareLinear",
            "Share a team doc to Linear as a document on the Linear issue or project of a task \
             it is linked to. Once per doc; later edits are not copied.",
            move |ctx: &Ctx<'_>, p: ShareParams| {
                let project = Board::project(ctx, &p.project)?;
                let linked = connection(ctx, &project)?;
                let mut ignored = Vec::new();
                let (client, _) = linear_clients(&b, &linked, &mut ignored)?;
                share_with(&b, ctx, &project, &client, &p.doc)
            },
        )
        .positional(&["doc"])
        .access(Access::Decide),
    );
}
