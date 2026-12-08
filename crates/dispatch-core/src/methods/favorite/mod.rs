//! Favourites: a person's own shortcuts to tasks, projects, views and docs,
//! in folders and in their order. They live in this machine's database as
//! personal records (`view::personal`), never in a line, and follow the
//! person to their other machines.
//!
//! A folder is a favourite of kind `folder` with a name; another favourite
//! sits in one by naming it as its `folder`. Order is a number: moving one
//! between two others takes the number between theirs (`place`).
//!
//! Owned by lane B (B4) of `docs/plans/2026-12-06-linear-parity.md`.

mod place;
#[cfg(test)]
mod tests;
mod types;

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};

use crate::methods::task::board::{Board, random_hex};
use crate::methods::view::personal::{self, Record};
use types::{AddParams, Favorite, FavoriteList, IdParams, MoveParams, NoParams};

const KIND: &str = "favorite";
const TARGETS: &[&str] = &["task", "project", "view", "doc", "folder"];

fn refuse_sessions(ctx: &Ctx<'_>) -> Result<(), RpcError> {
    if crate::methods::caller::is_session(ctx) {
        return Err(crate::methods::caller::personal_refused());
    }
    Ok(())
}

/// Every favourite in order: the top level by order, each folder followed
/// by its own favourites.
fn live(ctx: &Ctx<'_>) -> Result<Vec<Favorite>, RpcError> {
    let records = ctx.kernel.read(|conn| personal::all(conn, KIND, false))?;
    let mut all: Vec<Favorite> = records.iter().map(Favorite::from_record).collect();
    all.sort_by(|a, b| a.order.total_cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
    let folders: Vec<String> = all
        .iter()
        .filter(|f| f.kind == "folder")
        .map(|f| f.id.clone())
        .collect();
    let mut out = Vec::with_capacity(all.len());
    for top in all.iter().filter(|f| f.folder.is_none()) {
        out.push(top.clone());
        if top.kind == "folder" {
            out.extend(
                all.iter()
                    .filter(|f| f.folder.as_deref() == Some(&top.id))
                    .cloned(),
            );
        }
    }
    // One whose folder another machine removed first: at the end.
    out.extend(
        all.iter()
            .filter(|f| f.folder.as_ref().is_some_and(|d| !folders.contains(d)))
            .cloned(),
    );
    Ok(out)
}

fn get(ctx: &Ctx<'_>, id: &str) -> Result<Favorite, RpcError> {
    ctx.kernel
        .read(|conn| personal::get(conn, KIND, id))?
        .filter(|r| !r.removed)
        .map(|r| Favorite::from_record(&r))
        .ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no favourite `{id}`")))
}

fn save(board: &Board, ctx: &Ctx<'_>, f: &Favorite, removed: bool) -> Result<Favorite, RpcError> {
    let record = Record {
        kind: KIND.into(),
        id: f.id.clone(),
        value: f.value(),
        updated_ms: kernel::now_ms(),
        removed,
    };
    personal::save(board, ctx, record)?;
    Ok(f.clone())
}

/// The siblings' `(id, order)` in `folder`, in order, `skip` left out.
fn siblings(all: &[Favorite], folder: Option<&str>, skip: &str) -> Vec<(String, f64)> {
    all.iter()
        .filter(|f| f.folder.as_deref() == folder && f.id != skip)
        .map(|f| (f.id.clone(), f.order))
        .collect()
}

fn check_folder(all: &[Favorite], folder: Option<&str>) -> Result<(), RpcError> {
    match folder {
        None => Ok(()),
        Some(id) if all.iter().any(|f| f.id == id && f.kind == "folder") => Ok(()),
        Some(id) => Err(RpcError::invalid_params(format!("no folder `{id}`"))),
    }
}

fn add(board: &Board, ctx: &Ctx<'_>, p: AddParams) -> Result<Favorite, RpcError> {
    refuse_sessions(ctx)?;
    if !TARGETS.contains(&p.kind.as_str()) {
        return Err(RpcError::invalid_params(format!(
            "a favourite is a task, project, view, doc or folder, not `{}`",
            p.kind
        )));
    }
    let all = live(ctx)?;
    let folder = p.folder.filter(|f| !f.is_empty());
    if p.kind == "folder" {
        if folder.is_some() {
            return Err(RpcError::invalid_params("folders do not nest"));
        }
        if p.name.as_deref().is_none_or(|n| n.trim().is_empty()) {
            return Err(RpcError::invalid_params("a folder needs a name"));
        }
    } else if p.target.as_deref().is_none_or(str::is_empty) {
        return Err(RpcError::invalid_params(format!(
            "name the {} to favourite",
            p.kind
        )));
    }
    check_folder(&all, folder.as_deref())?;
    let project = match p.project.as_deref() {
        Some(key) if matches!(p.kind.as_str(), "task" | "doc" | "view") => {
            Some(Board::project_to_read(ctx, key)?.id)
        }
        _ => None,
    };
    if p.kind != "folder"
        && let Some(same) = all
            .iter()
            .find(|f| f.kind == p.kind && f.target == p.target && f.project == project)
    {
        return Ok(same.clone());
    }
    let order = place::place(&siblings(&all, folder.as_deref(), ""), None, None)
        .map_err(RpcError::invalid_params)?;
    let f = Favorite {
        id: format!("f-{}", random_hex()),
        kind: p.kind,
        target: p.target,
        project,
        name: p.name,
        folder,
        order,
    };
    save(board, ctx, &f, false)
}

fn move_to(board: &Board, ctx: &Ctx<'_>, p: MoveParams) -> Result<Favorite, RpcError> {
    refuse_sessions(ctx)?;
    let mut f = get(ctx, &p.id)?;
    let all = live(ctx)?;
    if let Some(folder) = p.folder {
        let folder = Some(folder).filter(|f| !f.is_empty());
        if f.kind == "folder" && folder.is_some() {
            return Err(RpcError::invalid_params("folders do not nest"));
        }
        check_folder(&all, folder.as_deref())?;
        f.folder = folder;
    }
    if let Some(name) = p.name {
        f.name = Some(name);
    }
    let sibs = siblings(&all, f.folder.as_deref(), &f.id);
    f.order = place::place(&sibs, p.before.as_deref(), p.after.as_deref())
        .map_err(RpcError::invalid_params)?;
    save(board, ctx, &f, false)
}

/// Remove a favourite. A folder's favourites move to the top level.
fn remove(board: &Board, ctx: &Ctx<'_>, p: &IdParams) -> Result<Favorite, RpcError> {
    refuse_sessions(ctx)?;
    let f = get(ctx, &p.id)?;
    if f.kind == "folder" {
        let all = live(ctx)?;
        for inside in all.iter().filter(|x| x.folder.as_deref() == Some(&f.id)) {
            let mut out = inside.clone();
            out.folder = None;
            out.order = place::place(&siblings(&live(ctx)?, None, &out.id), None, None)
                .map_err(RpcError::invalid_params)?;
            save(board, ctx, &out, false)?;
        }
    }
    save(board, ctx, &f, true)
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "favorite.add",
            "Favourite a task, project, view or doc, or make a folder.\n\nFavourites are yours \
             and follow you to your other machines. Adding one you have returns it.",
            move |ctx, p: AddParams| add(&b, ctx, p),
        )
        .positional(&["kind", "target"])
        .cli_fills(&["project"])
        .render(types::render_one),
    );
    table.add(
        method(
            "favorite.list",
            "Your favourites, folder by folder, in order.",
            |ctx, _: NoParams| {
                refuse_sessions(ctx)?;
                Ok(FavoriteList {
                    favorites: live(ctx)?,
                })
            },
        )
        .render(types::render_list),
    );
    let b = board.clone();
    table.add(
        method(
            "favorite.move",
            "Reorder a favourite (before or after another; to the end with neither), move it \
             into or out of a folder, or rename a folder.",
            move |ctx, p: MoveParams| move_to(&b, ctx, p),
        )
        .positional(&["id"])
        .render(types::render_one),
    );
    let b = board.clone();
    table.add(
        method(
            "favorite.remove",
            "Remove a favourite. A folder's favourites move to the top.",
            move |ctx, p: IdParams| remove(&b, ctx, &p),
        )
        .positional(&["id"])
        .render(|v| format!("Removed {}.", v["id"].as_str().unwrap_or(""))),
    );
    table.open_to_phone("favorite.list");
}
