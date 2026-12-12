//! What the board already holds, as the import plan reads it.

use std::collections::BTreeSet;

use integrate::linear::plan::{Have, HaveDoc, HaveLabel, HavePerson, HaveTask, Status};
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use serde_json::json;

use crate::methods::project::Project;
use crate::methods::task::board::Board;
use crate::methods::task::keys::project_key;

/// The board `project` shows now. `elsewhere` are the `external` values
/// other projects on this core link.
pub fn have(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    elsewhere: BTreeSet<String>,
) -> Result<Have, RpcError> {
    let statuses = ctx.kernel.call(
        ctx.caller,
        "project.statuses.get",
        json!({ "project": project.id }),
    )?;
    let statuses = statuses["statuses"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| Status {
            name: s["name"].as_str().unwrap_or("").to_owned(),
            kind: s["type"].as_str().unwrap_or("").to_owned(),
            color: s["color"].as_str().map(str::to_owned),
            description: s["description"].as_str().map(str::to_owned),
        })
        .collect();
    let key = project_key(project)?;
    ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            Ok(Have {
                key,
                statuses,
                people: home::people::people(state)
                    .into_iter()
                    .map(|(handle, p)| HavePerson {
                        handle,
                        name: p.name,
                        email: p.email,
                        linear: p.linear,
                    })
                    .collect(),
                labels: home::labels::live(state)
                    .map(|(id, item)| HaveLabel {
                        id: id.to_owned(),
                        name: item.value["name"].as_str().unwrap_or("").to_owned(),
                        parent: item.value["parent"].as_str().map(str::to_owned),
                        group: item.value["group"] == true,
                    })
                    .collect(),
                cycles: home::cycles::live(state)
                    .filter_map(|(_, item)| item.value["number"].as_u64())
                    .collect(),
                tasks: state
                    .tasks
                    .iter()
                    .filter(|(_, t)| !t.removed)
                    .map(|(id, t)| HaveTask {
                        id: id.clone(),
                        fields: t
                            .fields
                            .iter()
                            .map(|(k, f)| (k.clone(), f.value.clone()))
                            .collect(),
                        comments: t
                            .records
                            .iter()
                            .filter(|r| r.kind == "comment")
                            .filter_map(|r| r.entry["external"].as_str().map(str::to_owned))
                            .collect(),
                    })
                    .collect(),
                elsewhere,
                docs: state
                    .docs
                    .docs
                    .values()
                    .map(|d| HaveDoc {
                        id: d.id.clone(),
                        origin: d.origin.clone(),
                    })
                    .collect(),
            })
        })
    })
}

/// The `external` of every task in another project on this core that is
/// linked to the same team.
pub fn elsewhere(
    board: &Board,
    ctx: &Ctx<'_>,
    linked: &super::super::store::Linked,
) -> BTreeSet<String> {
    super::super::local::links_elsewhere(board, ctx, linked)
        .into_keys()
        .collect()
}
