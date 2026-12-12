//! Collections through the API: the `collection.changed` event, the
//! `collections` snapshot part, `collection.list`, and the two helpers every
//! lane's methods use to change and read a collection (`write`, `items`).
//!
//! A lane adds its own methods (`label.create`, `cycle.list`, ...) in its own
//! module, registered below in `methods/mod.rs` by step C0. It calls `write`
//! with an op its kind's rules in `home` take, and never adds a command,
//! event or snapshot part of its own for a collection.

#[cfg(test)]
mod tests;

use home::collection::Item;
use home::{Ack, Command};
use kernel::methods::{Ctx, MethodTable, event, method, snapshot};
use kernel::rpc::RpcError;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::methods::project::{self, Project};
use crate::methods::task::board::{Board, cid_or_new, refused};

/// One item of a project's collection, as events, the snapshot and lists
/// carry it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CollectionItem {
    pub project: String,
    /// The collection: `label`, `person`, `cycle`, `update`, ...
    pub kind: String,
    pub id: String,
    pub item: Item,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListParams {
    /// Project id or name.
    project: String,
    /// Which collection: `label`, `person`, `cycle`, `update`, `initiative`,
    /// `view`, `template`, `customer`, `release` or `automation`.
    kind: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct ItemList {
    /// The live items, by id.
    items: Vec<CollectionItem>,
}

/// Change one item: submit `op` on `kind`/`id` to the project's line, and
/// answer with the item as it now stands (a tombstone after a remove).
// The lanes' methods are its callers; until the first lands, only tests.
#[allow(dead_code)]
pub fn write(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    kind: &str,
    id: &str,
    op: Value,
) -> Result<Item, RpcError> {
    let command = Command::Collection {
        kind: kind.to_owned(),
        id: id.to_owned(),
        op,
    };
    match board.submit(ctx, project, &cid_or_new(None), &command)? {
        Ack::Applied { .. } => {}
        Ack::Refused(refusal) => return Err(refused(refusal)),
        Ack::Doc(_) | Ack::Memory(_) => {
            return Err(RpcError::internal(
                "a collection command was answered as a doc or memory command",
            ));
        }
    }
    ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            state
                .collections
                .get(kind)
                .and_then(|items| items.get(id))
                .cloned()
                .ok_or_else(|| {
                    RpcError::internal(format!("{kind} `{id}` was applied but not held"))
                })
        })
    })
}

/// The live items of `kind` in `project`, as this machine shows them.
pub fn items(
    board: &Board,
    conn: &Connection,
    project: &Project,
    kind: &str,
) -> Result<Vec<CollectionItem>, RpcError> {
    board.read(conn, project, |state, _| {
        Ok(live(&project.id, state, Some(kind)))
    })
}

fn live(project: &str, state: &home::Board, only: Option<&str>) -> Vec<CollectionItem> {
    state
        .collections
        .iter()
        .filter(|(kind, _)| only.is_none_or(|k| k == kind.as_str()))
        .flat_map(|(kind, items)| {
            items
                .iter()
                .filter(|(_, item)| !item.removed)
                .map(move |(id, item)| CollectionItem {
                    project: project.to_owned(),
                    kind: kind.clone(),
                    id: id.clone(),
                    item: item.clone(),
                })
        })
        .collect()
}

fn known(kind: &str) -> Result<(), RpcError> {
    if home::collection::kind(kind).is_some() {
        return Ok(());
    }
    Err(refused(home::Refusal::UnknownCollection {
        kind: kind.to_owned(),
    }))
}

/// Add the collection event, snapshot part and `collection.list`.
pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_event(event::<CollectionItem>(
        "collection.changed",
        "An item of a collection (a label, person, cycle, ...) was put or removed.",
        "Replace the item {project, kind, id} in `collections` with `item`; \
         drop it when `item.removed`.",
    ));
    let b = board.clone();
    table.add_snapshot(snapshot("collections", move |conn| {
        let mut all: Vec<CollectionItem> = Vec::new();
        for p in project::all(conn)? {
            b.read(conn, &p, |state, _| {
                all.extend(live(&p.id, state, None));
                Ok(())
            })?;
        }
        Ok(all)
    }));
    let b = board.clone();
    table.add(
        method(
            "collection.list",
            "List the live items of one collection in a project.",
            move |ctx, p: ListParams| {
                known(&p.kind)?;
                let project = Board::project_to_read(ctx, &p.project)?;
                let items = ctx.kernel.read(|conn| items(&b, conn, &project, &p.kind))?;
                Ok(ItemList { items })
            },
        )
        .positional(&["kind"])
        .cli_fills(&["project"])
        .render(|v| {
            let list = v["items"].as_array().map(Vec::as_slice).unwrap_or_default();
            if list.is_empty() {
                return "no items".into();
            }
            list.iter()
                .map(|i| {
                    format!(
                        "- {} {}",
                        i["id"].as_str().unwrap_or(""),
                        i["item"]["value"]
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        }),
    );
}
