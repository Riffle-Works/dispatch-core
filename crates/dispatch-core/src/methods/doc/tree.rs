//! Docs as a tree and their history: `doc.tree`, `doc.move`, `doc.diff`
//! and `doc.revert`. The rules are `docs::tree` and `docs::history`.

use docs::history::Change;
use docs::rules::Op;
use docs::tree::Node;
use docs::{Doc, Library, Scope, Status};
use kernel::methods::{MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::types::{Author, DocSummary, summary};
use super::{add, handlers, render, shelf};
use crate::methods::task::board::Board;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TreeParams {
    pub project: String,
    /// Only `team` or `personal` docs; both by default, team first.
    pub scope: Option<Scope>,
    /// Archived docs too. Left out, an archived doc is hidden and its pages
    /// show in its place.
    #[serde(default)]
    pub include_archived: bool,
}

/// One doc and its pages.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TreeNode {
    pub doc: DocSummary,
    pub children: Vec<TreeNode>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DocTree {
    /// The docs at the top, each with its pages, in order.
    pub docs: Vec<TreeNode>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MoveParams {
    pub project: String,
    pub doc: String,
    /// The doc to put it under (id or slug, in the same scope). Left out:
    /// the top.
    pub parent: Option<String>,
    /// The sibling to put it just before. Left out: last.
    pub before: Option<String>,
    pub author: Author,
    pub cid: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DiffParams {
    pub project: String,
    pub doc: String,
    /// A revision number or id, or a proposal's id. Left out: the revision
    /// before `to`.
    pub from: Option<String>,
    /// The same. Left out: the head.
    pub to: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DocDiff {
    pub doc: DocSummary,
    /// The revision numbers compared; null for a proposal.
    pub from: Option<u32>,
    pub to: Option<u32>,
    /// Where `to` differs from `from`, in order.
    pub changes: Vec<Change>,
    /// The same as a unified diff without context lines.
    pub text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RevertParams {
    pub project: String,
    pub doc: String,
    /// The revision whose title and body become the new head.
    pub rev: u32,
    pub author: Author,
    pub cid: Option<String>,
}

fn nodes(project: &str, lib: &Library, ns: Vec<Node>) -> Vec<TreeNode> {
    ns.into_iter()
        .map(|n| TreeNode {
            doc: summary(project, &lib.docs[&n.id]),
            children: nodes(project, lib, n.children),
        })
        .collect()
}

/// A revision's (title, body, number) by number or id.
fn version<'a>(doc: &'a Doc, r: &str) -> Result<(&'a str, &'a str, Option<u32>), RpcError> {
    match r.parse::<u32>().ok().and_then(|n| doc.revision(n)) {
        Some(rev) => Ok((&rev.title, &rev.body, Some(rev.n))),
        None => doc
            .find(r)
            .ok_or_else(|| RpcError::not_found(format!("{} has no revision `{r}`", doc.handle()))),
    }
}

fn diff(doc: &Doc, project: &str, p: &DiffParams) -> Result<DocDiff, RpcError> {
    let head = doc.head().n.to_string();
    let (_, new, to) = version(doc, p.to.as_deref().unwrap_or(&head))?;
    let before = to.map_or(head.clone(), |n| n.saturating_sub(1).max(1).to_string());
    let (_, old, from) = version(doc, p.from.as_deref().unwrap_or(&before))?;
    let changes = docs::history::diff(old, new);
    Ok(DocDiff {
        doc: summary(project, doc),
        from,
        to,
        text: docs::history::unified(&changes),
        changes,
    })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "doc.tree",
            "List docs as a tree: each doc with its pages, in order.",
            move |ctx, p: TreeParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                let mut docs = Vec::new();
                for scope in [Scope::Team, Scope::Personal] {
                    if p.scope.is_some_and(|s| s != scope) {
                        continue;
                    }
                    shelf::read(&b, ctx, &project, scope, |lib| {
                        let keep = |d: &Doc| p.include_archived || d.status != Status::Archived;
                        docs.extend(nodes(&project.id, lib, docs::tree::tree(lib, &keep)));
                        Ok(())
                    })?;
                }
                Ok(DocTree { docs })
            },
        )
        .render(render::tree),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.move",
            "Put a doc under another doc (or at the top), before a sibling or last.\n\nA doc \
             cannot go under one of its own pages. Deleting a doc keeps its pages: they move \
             up into its place.",
            move |ctx, p: MoveParams| {
                let project = Board::project(ctx, &p.project)?;
                let op = Op::Move {
                    doc: p.doc.clone(),
                    parent: p.parent,
                    before: p.before,
                };
                handlers::write_ref(&b, ctx, &project, &p.doc, (p.cid, p.author), op)
            },
        )
        .positional(&["doc"])
        .render(render::saved),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.diff",
            "What changed between two revisions of a doc: the one before the head and the head \
             by default.",
            move |ctx, p: DiffParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                let scope = shelf::locate(&b, ctx, &project, &p.doc)?;
                shelf::read(&b, ctx, &project, scope, |lib| {
                    let doc = lib.resolve(&p.doc).ok_or_else(|| {
                        handlers::refused(docs::Refusal::NotFound {
                            what: format!("doc `{}`", p.doc),
                        })
                    })?;
                    diff(doc, &project.id, &p)
                })
            },
        )
        .positional(&["doc", "from", "to"])
        .render(|v| v["text"].as_str().unwrap_or("").to_owned()),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.revert",
            "Make an older revision's title and body the doc's head, as a new revision.\n\nLike \
             any edit, a revert of an accepted team doc by anyone but a person is proposed for \
             review.",
            move |ctx, p: RevertParams| {
                let project = Board::project(ctx, &p.project)?;
                let op = Op::Revert {
                    doc: p.doc.clone(),
                    rev: p.rev,
                };
                handlers::write_ref(&b, ctx, &project, &p.doc, (p.cid, p.author), op)
            },
        )
        .positional(&["doc", "rev"])
        .render(render::saved),
    );
}
