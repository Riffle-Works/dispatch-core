//! Doc methods: team docs in the project's line, personal docs on this
//! machine, one API for both.
//!
//! The MCP (phase 3) maps its tools onto these: `doc_list` → `doc.list`,
//! `doc_read` → `doc.get`, `doc_search` → `doc.search`, `doc_save` →
//! `doc.create` (no doc), `doc.edit` (ops) or `doc.save` (a whole body),
//! and `doc_link` → `doc.link`. A run's prompt takes `doc.prompt`.
//!
//! Docs nest: a doc may be a page of another (`parent`), and `doc.tree`,
//! `doc.move`, `doc.diff` and `doc.revert` live in `tree`.

mod folder;
#[cfg(test)]
mod folder_tests;
mod git_status;
mod handlers;
mod render;
mod review;
pub(crate) mod share;
mod shelf;
mod source;
mod source_api;
mod tree;
#[cfg(test)]
mod tree_tests;
mod types;

use docs::Scope;
use docs::rules::Op;
use kernel::methods::{MethodDef, MethodTable, event, method, snapshot};
use kernel::rpc::RpcError;

use crate::methods::project;
use crate::methods::task::board::Board;
pub use shelf::emit;
use types::{
    AttachParams, DocChangedEvent, DocList, DocRemovedEvent, DocSummary, EditParams, GetParams,
    HitList, LinkParams, ListParams, Prompt, PromptParams, RenameParams, SaveParams, SearchParams,
    summary,
};

pub(super) fn add(table: &mut MethodTable, def: MethodDef) {
    table.add(def.cli_fills(&["project"]));
}

/// Add the doc methods, events, snapshot part and migrations.
pub fn register(table: &mut MethodTable, board: &Board) {
    let homes = board.homes.clone();
    table.add_migrations(shelf::MIGRATIONS);
    table.add_migrations(source::MIGRATIONS);
    table.add_event(event::<DocChangedEvent>(
        "doc.changed",
        "A doc was created or changed.",
        "Replace the doc {doc.project, doc.id} in `docs` with `doc`, or add it.",
    ));
    table.add_event(event::<DocRemovedEvent>(
        "doc.removed",
        "A doc was deleted.",
        "Remove the doc {project, id} from `docs`.",
    ));
    let h = homes.clone();
    table.add_snapshot(snapshot("docs", move |conn| {
        let mut all: Vec<DocSummary> = Vec::new();
        for p in project::all(conn)? {
            if source::stored(conn, &p.id)?.is_some() {
                // The folder's docs as last read; git is not asked here.
                let lib = folder::load(conn, &p.id)?;
                all.extend(lib.docs.values().map(|d| summary(&p.id, d)));
            } else {
                h.with(&p.id, |log| {
                    all.extend(log.state().docs.docs.values().map(|d| summary(&p.id, d)));
                    Ok(())
                })?;
            }
            all.extend(
                shelf::personal(conn, &p.id)?
                    .docs
                    .values()
                    .map(|d| summary(&p.id, d)),
            );
        }
        Ok(all)
    }));
    let board = board.clone();
    register_reads(table, &board);
    register_finds(table, &board);
    register_writes(table, &board);
    register_links(table, &board);
    share::register(table, &board);
    tree::register(table, &board);
    review::register(table, &board);
    source_api::register(table, &board);
}

fn register_reads(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "doc.list",
            "List docs, team and personal. Archived ones only with --include-archived.",
            move |ctx, p: ListParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                let mut docs = Vec::new();
                for scope in [Scope::Team, Scope::Personal] {
                    if p.scope.is_some_and(|s| s != scope) {
                        continue;
                    }
                    let target = p.task.as_ref().map(|t| format!("task:{t}"));
                    shelf::read(&b, ctx, &project, scope, |lib| {
                        docs.extend(
                            lib.docs
                                .values()
                                .filter(|d| {
                                    p.status.map_or(
                                        p.include_archived || d.status != docs::Status::Archived,
                                        |s| d.status == s,
                                    )
                                })
                                .filter(|d| {
                                    target
                                        .as_ref()
                                        .is_none_or(|t| d.links.iter().any(|l| l.target == *t))
                                })
                                .map(|d| summary(&project.id, d)),
                        );
                        Ok(())
                    })?;
                }
                shelf::mark(ctx, &project, &mut docs)?;
                Ok(DocList { docs })
            },
        )
        .reads()
        .render(render::list),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.get",
            "Read a doc, one section of it (`slug#anchor` or --section), or an older revision.",
            move |ctx, p: GetParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                handlers::get(&b, ctx, &project, &p)
            },
        )
        .reads()
        .positional(&["doc"])
        .render(|v| v["text"].as_str().unwrap_or("").to_owned()),
    );
}

fn register_finds(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "doc.search",
            "Search docs by words: titles count most, then headings, then text.",
            move |ctx, p: SearchParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                let limit = p.limit.unwrap_or(10).min(50) as usize;
                let mut hits = Vec::new();
                for scope in [Scope::Team, Scope::Personal] {
                    shelf::read(&b, ctx, &project, scope, |lib| {
                        hits.extend(docs::search::search(
                            lib.docs.values(),
                            &p.query,
                            p.include_archived,
                            limit,
                        ));
                        Ok(())
                    })?;
                }
                hits.sort_by_key(|h| std::cmp::Reverse(h.score));
                hits.truncate(limit);
                Ok(HitList { hits })
            },
        )
        .reads()
        .positional(&["query"]),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.prompt",
            "The `## Docs` section of a task's prompt: the docs it and its parents link.",
            move |ctx, p: PromptParams| {
                let project = Board::project(ctx, &p.project)?;
                Ok(Prompt {
                    text: handlers::prompt(&b, ctx, &project, &p.task, p.tools.unwrap_or(true))?,
                })
            },
        )
        .positional(&["task"])
        .render(|v| v["text"].as_str().unwrap_or("(no linked docs)").to_owned()),
    );
}

fn register_writes(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "doc.create",
            "Create a doc. Team docs travel with the project; personal ones stay here.",
            move |ctx, p: types::CreateParams| {
                let project = Board::project(ctx, &p.project)?;
                handlers::create(&b, ctx, &project, p)
            },
        )
        .positional(&["title"])
        .render(render::saved),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.edit",
            "Edit a doc's sections: replace, insert or append, all or none.\n\nAn edit to an \
             accepted team doc by anyone but a person is proposed for review.",
            move |ctx, p: EditParams| {
                let project = Board::project(ctx, &p.project)?;
                let op = Op::Edit {
                    doc: p.doc.clone(),
                    ops: p.ops,
                    base: p.base,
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
            "doc.save",
            "Save a doc's whole body against the revision you read.\n\nIf the head moved, your \
             text is merged with it; overlapping changes are refused and shown.",
            move |ctx, p: SaveParams| {
                let project = Board::project(ctx, &p.project)?;
                let body = docs::model::normalize(&p.body);
                docs::model::check_body(&body).map_err(RpcError::invalid_params)?;
                let title = p
                    .title
                    .as_deref()
                    .map(docs::model::check_title)
                    .transpose()
                    .map_err(RpcError::invalid_params)?;
                let op = Op::Save {
                    doc: p.doc.clone(),
                    body,
                    title,
                    base: p.base,
                };
                handlers::write_ref(&b, ctx, &project, &p.doc, (p.cid, p.author), op)
            },
        )
        .positional(&["doc"])
        .render(render::saved),
    );
}

fn register_links(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "doc.link",
            "Link a doc to a task (as its spec, a plan, or context), a doc or a memory entry.",
            move |ctx, p: LinkParams| {
                let project = Board::project(ctx, &p.project)?;
                let op = Op::Link {
                    doc: p.doc.clone(),
                    target: p.target,
                    rel: p.rel.unwrap_or(docs::Rel::Context),
                    remove: p.remove,
                    replace: p.replace,
                };
                handlers::write_ref(&b, ctx, &project, &p.doc, (p.cid, p.author), op)
            },
        )
        .positional(&["doc", "target"])
        .render(render::saved),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.attach",
            "Attach an image to a doc; refer to it in the body as `![alt](asset:<name>)`.",
            move |ctx, p: AttachParams| {
                let project = Board::project(ctx, &p.project)?;
                handlers::attach(&b, ctx, &project, p)
            },
        )
        .positional(&["doc", "file"])
        .paths(&["file"])
        .render(render::saved),
    );
    let b = board.clone();
    add(
        table,
        method(
            "doc.rename",
            "Give a doc a new slug. The old one keeps resolving and is never reused.",
            move |ctx, p: RenameParams| {
                let project = Board::project(ctx, &p.project)?;
                docs::model::check_slug(&p.slug).map_err(RpcError::invalid_params)?;
                let op = Op::Rename {
                    doc: p.doc.clone(),
                    slug: p.slug,
                };
                handlers::write_ref(&b, ctx, &project, &p.doc, (p.cid, None), op)
            },
        )
        .positional(&["doc", "slug"])
        .render(render::saved),
    );
}

/// A team doc an import makes, as `doc.create` would, with its origin.
pub struct Imported<'a> {
    /// Where it came from, such as `linear-document:<id>`; an import finds
    /// it again by this.
    pub origin: String,
    pub title: &'a str,
    pub body: &'a str,
    /// The origin of the doc it is a page of, which must already be here.
    pub parent: Option<String>,
    /// `task:<id>` targets, linked as context.
    pub links: &'a [String],
    /// Who writes it: an import's own actor, never a person, so its text
    /// stays unreviewed until a person reads it.
    pub by: &'a str,
}

/// Make a team doc from an import. Refused when its parent is not here
/// yet: a later import, with the parent made, makes it.
pub fn import(
    board: &Board,
    ctx: &kernel::methods::Ctx<'_>,
    project: &project::Project,
    doc: &Imported<'_>,
) -> Result<(), RpcError> {
    let parent = match &doc.parent {
        None => None,
        Some(origin) => Some(shelf::read(board, ctx, project, Scope::Team, |lib| {
            lib.docs
                .values()
                .find(|d| d.origin.as_deref() == Some(origin.as_str()))
                .map(|d| d.id.clone())
                .ok_or_else(|| {
                    RpcError::not_found(format!("its parent `{origin}` is not here yet"))
                })
        })?),
    };
    let title = docs::model::cut(doc.title.trim(), docs::model::TITLE_BYTES);
    let title = docs::model::check_title(title).map_err(RpcError::invalid_params)?;
    let body = docs::model::normalize(doc.body);
    docs::model::check_body(&body).map_err(RpcError::invalid_params)?;
    let op = Op::Create(docs::NewDoc {
        slug: None,
        title,
        body,
        scope: Scope::Team,
        links: doc
            .links
            .iter()
            .map(|t| docs::NewLink {
                target: t.clone(),
                rel: docs::Rel::Context,
            })
            .collect(),
        origin: Some(doc.origin.clone()),
        parent,
    });
    // The command id is the origin's, so a retry makes the doc once.
    let cid = format!("import-{}", doc.origin);
    handlers::write(board, ctx, project, Scope::Team, (&cid, doc.by), op).map(|_| ())
}
