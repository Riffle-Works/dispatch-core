//! `doc.source.get`, `doc.source.set` and `doc.source.import`: choosing
//! where a project's team docs live, and bringing the core's into a folder.

use docs::Status;
use docs::model::Link;
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::folder::{self, Skipped};
use super::source::{self, Kind, Stored};
use crate::methods::caller::principal;
use crate::methods::project::Project;
use crate::methods::task::board::Board;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct GetParams {
    project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SetParams {
    project: String,
    /// The folder, relative to the top of the repo (`docs`). Left out, the
    /// core keeps the docs again.
    folder: Option<String>,
    /// Another registered project whose repo holds the folder, by id, name
    /// or path. Left out, it is this project's repo.
    from: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ImportParams {
    project: String,
}

/// Where a project's team docs live.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SourceView {
    project: String,
    kind: Kind,
    /// The project whose repo holds the folder.
    from: Option<String>,
    /// The folder, relative to that repo's top.
    folder: Option<String>,
    /// The folder on this machine.
    path: Option<String>,
    /// How many docs the folder holds.
    docs: usize,
    /// Files in the folder not read as docs, and why.
    skipped: Vec<Skipped>,
}

/// One file `doc.source.import` wrote.
#[derive(Debug, Serialize, JsonSchema)]
struct Written {
    /// The core doc's slug.
    doc: String,
    /// Relative to the docs folder.
    path: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Imported {
    written: Vec<Written>,
    /// Docs not written, because a file was already there.
    skipped: Vec<Skipped>,
    notice: String,
}

fn person_only(ctx: &Ctx<'_>, what: &str) -> Result<(), RpcError> {
    if docs::review::is_person(&principal(ctx)) {
        Ok(())
    } else {
        Err(RpcError::new(
            ErrorKind::Forbidden,
            format!("only a person can {what}"),
        ))
    }
}

pub(super) fn register(table: &mut MethodTable, board: &Board) {
    super::add(
        table,
        method(
            "doc.source.get",
            "Where a project's team docs live: the core, or a folder of a repo.",
            move |ctx, p: GetParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                view(ctx, &project)
            },
        )
        .render(render),
    );
    super::add(
        table,
        method(
            "doc.source.set",
            "Keep a project's team docs as Markdown files in a folder of its repo, or of \
             another project's repo; with no folder, the core keeps them again.\n\nThe \
             folder is made when missing. Docs written through Dispatch become file \
             changes there; nothing is committed. The core's own docs are not moved: \
             `doc source import` copies them in.",
            move |ctx, p: SetParams| {
                let project = Board::project(ctx, &p.project)?;
                person_only(ctx, "choose where docs live")?;
                ctx.kernel.write(|w| {
                    let stored = match &p.folder {
                        None => None,
                        Some(f) => {
                            let owner = source::owner(w.conn(), &project, p.from.as_deref())?;
                            source::make(&source::top_of(&owner)?, f)?;
                            Some(Stored {
                                repo_project: owner.id,
                                folder: f.trim_end_matches('/').to_owned(),
                            })
                        }
                    };
                    source::store(w.conn(), &project.id, stored.as_ref())
                })?;
                view(ctx, &project)
            },
        )
        .positional(&["folder"])
        .render(render),
    );
    let b = board.clone();
    super::add(
        table,
        method(
            "doc.source.import",
            "Copy the core's team docs into the project's docs folder, pages into their \
             parent's folder, keeping status and links. A file already there is left as \
             it is; archived docs stay behind, and the core's copies are kept.",
            move |ctx, p: ImportParams| {
                let project = Board::project(ctx, &p.project)?;
                person_only(ctx, "bring docs into a folder")?;
                import(&b, ctx, &project)
            },
        ),
    );
}

fn view(ctx: &Ctx<'_>, project: &Project) -> Result<SourceView, RpcError> {
    let Some(stored) = ctx.kernel.read(|c| source::stored(c, &project.id))? else {
        return Ok(SourceView {
            project: project.id.clone(),
            kind: Kind::Core,
            from: None,
            folder: None,
            path: None,
            docs: 0,
            skipped: Vec::new(),
        });
    };
    let found = ctx.kernel.read(|c| source::locate(c, &stored))?;
    let (docs, skipped) = folder::read(ctx.kernel, &found, &project.id, |lib, skipped| {
        Ok((lib.docs.len(), skipped.to_vec()))
    })?;
    Ok(SourceView {
        project: project.id.clone(),
        kind: Kind::Folder,
        from: Some(stored.repo_project),
        folder: Some(stored.folder),
        path: Some(found.root.to_string_lossy().into_owned()),
        docs,
        skipped,
    })
}

fn render(v: &serde_json::Value) -> String {
    match (v["folder"].as_str(), v["path"].as_str()) {
        (Some(f), Some(p)) => format!("{f} ({p}): {} docs", v["docs"]),
        _ => "the core keeps this project's docs".into(),
    }
}

fn import(board: &Board, ctx: &Ctx<'_>, project: &Project) -> Result<Imported, RpcError> {
    let found = super::shelf::folder_of(ctx, project)?.ok_or_else(|| {
        RpcError::conflict("this project's docs live in the core")
            .hint("Choose a folder first: `dispatch-core doc source set <folder>`.")
    })?;
    let core = board.read_replica(project, |log| Ok(log.state().docs.clone()))?;
    let mut written = Vec::new();
    let mut skipped = Vec::new();
    let mut carry: Vec<(String, Status, Vec<Link>)> = Vec::new();
    for file in docs::folder::export(&core) {
        let doc = &core.docs[&file.doc];
        if std::fs::symlink_metadata(found.root.join(&file.path)).is_ok() {
            skipped.push(Skipped {
                path: file.path,
                why: format!("a file is already there; `{}` was not written", doc.slug),
            });
            continue;
        }
        folder::write_file(&found.root, &file.path, &file.text)?;
        carry.push((file.path.clone(), doc.status, doc.links.clone()));
        written.push(Written {
            doc: doc.slug.clone(),
            path: file.path,
        });
    }
    folder::adopt(ctx.kernel, &found, &project.id, &carry)?;
    Ok(Imported {
        written,
        skipped,
        notice: "The core still holds its copies; the folder's files are changed, not \
                 committed."
            .into(),
    })
}
