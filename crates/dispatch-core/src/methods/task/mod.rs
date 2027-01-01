//! Task methods: the board through the API.
//!
//! Each change is admitted here (the project resolved, fields validated
//! against the project's config, ids and command ids minted), then handed to
//! the project's sequencer, whose rules decide it. The rules' events are
//! re-emitted into the kernel's log, with the project they belong to, so
//! `events.subscribe` carries the board.

pub(crate) mod board;
mod caller;
mod estimate;
mod handlers;
mod history;
pub(crate) mod keys;
mod links;
mod many;
mod moves;
pub(crate) mod refs;
mod relations;
mod render;
#[cfg(test)]
mod tests;
mod trash;
pub(crate) mod types;

pub use trash::run_daily;

use std::sync::Arc;

use home::Command;
use home::next::{self, Weights};
use home::rules::relations::Related;
use kernel::methods::{Access, MethodDef, MethodTable, event, method, snapshot};
use kernel::rpc::RpcError;
use serde_json::Value;

use crate::homes::{Homes, status_model};
use crate::links::Links;
use crate::methods::import::ImportParams;
use crate::methods::project;
use board::{Board, applied, cid_or_new};
use handlers::{append, create, import, matches, set};
use render::{render_full, render_list, render_next, render_one};
use types::{
    AppendParams, ClaimGrantedEvent, ClaimParams, ClaimReleasedEvent, Claimed, CommentParams,
    CreateParams, GetParams, HomeMovedEvent, ListParams, NextList, NextParams, ProjectClaim,
    ReleaseParams, Released, RemoveParams, Removed, SetParams, TaskAppendedEvent, TaskFieldsEvent,
    TaskList, TaskRemovedEvent, TaskView, view,
};

/// Every task method takes a project, which the CLI fills from the working
/// directory.
fn add(table: &mut MethodTable, def: MethodDef) {
    table.add(def.cli_fills(&["project"]));
}

/// The same, open to sessions: a run's agent reads the board, comments,
/// and changes the task it holds. Handlers check what a session may touch.
fn add_open(table: &mut MethodTable, def: MethodDef) {
    add(table, def.access(Access::Session));
}

/// Add the task methods, events and snapshot parts.
pub fn register(
    table: &mut MethodTable,
    homes: Arc<Homes>,
    links: Arc<Links>,
    sessions: Arc<sessions::Sessions>,
) -> Board {
    let board = Board {
        homes,
        links,
        sessions,
    };
    register_events(table, &board);
    register_reads(table, &board);
    register_edits(table, &board);
    register_claims(table, &board);
    keys::register(table, &board);
    many::register(table, &board);
    trash::register(table, &board);
    history::register(table, &board);
    moves::register(table, &board);
    refs::register(table, &board);
    board
}

/// Methods that read the board.
fn register_reads(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add_open(
        table,
        method(
            "task.get",
            "Show a task, with its records.",
            move |ctx, p: GetParams| b.task(ctx, &Board::project_to_read(ctx, &p.project)?, &p.id),
        )
        .reads()
        .positional(&["id"])
        .render(render_full),
    );
    let b = board.clone();
    add_open(
        table,
        method(
            "task.list",
            "List tasks, open ones unless --all.\n\nFilters combine; each names one value.",
            move |ctx, p: ListParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                let model = status_model(std::path::Path::new(&project.path))?;
                let key = keys::project_key(&project)?;
                let tasks = ctx.kernel.read(|conn| {
                    b.read(conn, &project, |state, pending| {
                        let index = Related::of(state, &model);
                        Ok(state
                            .tasks
                            .iter()
                            .filter(|(_, t)| !t.removed)
                            .map(|(id, t)| {
                                view(&project.id, &key, id, t, false, pending.contains(id))
                                    .related_in(&index)
                            })
                            .collect::<Vec<_>>())
                    })
                })?;
                // Filtered once the store is let go.
                let tasks = tasks
                    .into_iter()
                    .filter(|t| matches(t, &p, &model))
                    .collect();
                Ok(TaskList { tasks })
            },
        )
        .reads()
        .render(render_list),
    );
    let b = board.clone();
    add_open(
        table,
        method(
            "task.next",
            "What to work on next: ready, unblocked, unclaimed work, best first.\n\nThe score is \
             the weighted mean of urgency, unblocking value and age; each factor says why.",
            move |ctx, p: NextParams| {
                let project = Board::project_to_read(ctx, &p.project)?;
                let model = status_model(std::path::Path::new(&project.path))?;
                let mut tasks = ctx.kernel.read(|conn| {
                    b.read(conn, &project, |state, _| {
                        Ok(next::rank(
                            state,
                            &model,
                            Weights::default(),
                            kernel::now_ms(),
                        ))
                    })
                })?;
                tasks.truncate(p.limit.unwrap_or(10) as usize);
                Ok(NextList { tasks })
            },
        )
        .reads()
        .render(render_next),
    );
}

/// Methods that change tasks.
fn register_edits(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "task.create",
            "Create a task.\n\nUnnamed fields take the project's defaults; the status starts at \
             the first backlog status unless given.",
            move |ctx, p: CreateParams| create(&b, ctx, p),
        )
        .positional(&["title"])
        .render(|v| render_one(&v["task"])),
    );
    let b = board.clone();
    add_open(
        table,
        method(
            "task.set",
            "Change a task's fields.\n\nWith `base`, a field someone changed since you read it \
             is not applied and comes back in `stale`.",
            move |ctx, p: SetParams| set(&b, ctx, p),
        )
        .positional(&["id"])
        .render(|v| render_one(&v["task"])),
    );
    let b = board.clone();
    add_open(
        table,
        method(
            "task.comment",
            "Comment on a task.",
            move |ctx, p: CommentParams| {
                append(
                    &b,
                    ctx,
                    &p.project,
                    &p.id,
                    "comment",
                    Value::from(p.text),
                    p.cid,
                )
            },
        )
        .positional(&["id", "text"])
        .render(|v| format!("Commented at seq {}.", v["seq"])),
    );
    let b = board.clone();
    add_open(
        table,
        method(
            "task.append",
            "Append a record to a task: a comment, finding, ledger entry or evidence.",
            move |ctx, p: AppendParams| {
                let project = Board::project(ctx, &p.project)?;
                let id = b.resolve(ctx, &project, &p.id)?;
                b.check_holds(ctx, &project, &id)?;
                append(&b, ctx, &p.project, &id, &p.kind, p.entry, p.cid)
            },
        ),
    );
    let b = board.clone();
    add(
        table,
        method(
            "task.remove",
            "Remove a task to the trash, where it can be restored for thirty days.\n\nWith \
             `--purge` it is removed for good. Its id is never reused.",
            move |ctx, p: RemoveParams| {
                let project = Board::project(ctx, &p.project)?;
                let id = b.resolve(ctx, &project, &p.id)?;
                let command = if p.purge {
                    Command::Remove { id: id.clone() }
                } else {
                    Command::Trash { id: id.clone() }
                };
                applied(b.submit(ctx, &project, &cid_or_new(p.cid), &command)?)?;
                Ok(Removed { id })
            },
        )
        .positional(&["id"])
        .render(|v| format!("Removed {}.", v["id"].as_str().unwrap_or(""))),
    );
}

/// A claim as the CLI prints it: who holds it, then each overlap.
fn render_claimed(v: &Value) -> String {
    let strs = |v: &Value| -> String {
        let all: Vec<&str> = v
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        all.join(", ")
    };
    let mut lines = vec![format!(
        "{} holds {}.",
        v["holder"].as_str().unwrap_or(""),
        v["task"].as_str().unwrap_or("")
    )];
    lines.extend(v["overlaps"].as_array().into_iter().flatten().map(|o| {
        format!(
            "May conflict with {} (held by {}): {}",
            o["task"].as_str().unwrap_or(""),
            o["holder"].as_str().unwrap_or(""),
            strs(&o["paths"])
        )
    }));
    lines.join("\n")
}

/// Claims, and copying an old board in.
fn register_claims(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add_open(
        table,
        method(
            "task.claim",
            "Claim a task for a holder, declaring the paths it expects to change.\n\nRefused \
             only when someone else holds the task. Declared paths are advisory: other claims \
             whose paths overlap are listed in `overlaps`, so their Overseers know the tasks \
             may conflict when they merge.",
            move |ctx, p: ClaimParams| {
                let project = Board::project(ctx, &p.project)?;
                b.check_holder(ctx, &p.holder)?;
                let id = b.resolve(ctx, &project, &p.id)?;
                let command = Command::Claim {
                    task: id.clone(),
                    holder: p.holder,
                    writes: p.writes.unwrap_or_default(),
                };
                applied(b.submit(ctx, &project, &cid_or_new(p.cid), &command)?)?;
                ctx.kernel.read(|conn| {
                    b.read(conn, &project, |state, _| {
                        let claim = state
                            .claims
                            .get(&id)
                            .cloned()
                            .ok_or_else(|| RpcError::internal("the claim was not kept"))?;
                        let overlaps = state.overlaps(&claim.task, &claim.writes);
                        Ok(Claimed { claim, overlaps })
                    })
                })
            },
        )
        .positional(&["id"])
        .render(render_claimed),
    );
    let b = board.clone();
    add_open(
        table,
        method(
            "task.release",
            "Release a claim. Only its holder can.",
            move |ctx, p: ReleaseParams| {
                let project = Board::project(ctx, &p.project)?;
                b.check_holder(ctx, &p.holder)?;
                let id = b.resolve(ctx, &project, &p.id)?;
                let command = Command::Release {
                    task: id.clone(),
                    holder: p.holder.clone(),
                };
                applied(b.submit(ctx, &project, &cid_or_new(p.cid), &command)?)?;
                Ok(Released {
                    id,
                    holder: p.holder,
                })
            },
        )
        .positional(&["id"])
        .render(|v| format!("Released {}.", v["id"].as_str().unwrap_or(""))),
    );
    let b = board.clone();
    add(
        table,
        method(
            "project.import",
            "Copy a project's board from today's Dispatch.\n\nReads `.dispatch/` (its SQLite \
             database or its task files) read-only. Importing again changes nothing.",
            move |ctx, p: ImportParams| import(&b, ctx, p),
        )
        .paths(&["from"])
        .render(|v| {
            format!(
                "Imported {} tasks, {} comments, {} findings and {} ledger entries from {} ({} skipped).",
                v["tasks"],
                v["comments"],
                v["findings"],
                v["ledger"],
                v["source"].as_str().unwrap_or(""),
                v["skipped"]
            )
        }),
    );
}

fn register_events(table: &mut MethodTable, board: &Board) {
    table.add_event(event::<TaskFieldsEvent>(
        "task.created",
        "A task was created.",
        "Add a task {project, id} with `fields`, each at rev `rev`.",
    ));
    table.add_event(event::<TaskFieldsEvent>(
        "task.changed",
        "Some of a task's fields changed.",
        "Set each of `fields` on task {project, id}, each at rev `rev`.",
    ));
    table.add_event(event::<TaskAppendedEvent>(
        "task.appended",
        "A record was appended to a task.",
        "Append `record` to the records of task {project, id}.",
    ));
    table.add_event(event::<TaskRemovedEvent>(
        "task.removed",
        "A task was removed.",
        "Remove task {project, id}.",
    ));
    table.add_event(event::<ClaimGrantedEvent>(
        "claim.granted",
        "A task was claimed, or its claim widened.",
        "Put `claim` in `claims`, replacing any for {project, claim.task}.",
    ));
    table.add_event(event::<HomeMovedEvent>(
        "home.moved",
        "A project's home moved to another core.",
        "Nothing to apply to tasks; the project is now sequenced by `home.machine`.",
    ));
    table.add_event(event::<ClaimReleasedEvent>(
        "claim.released",
        "A claim ended.",
        "Remove the claim for {project, task} from `claims`.",
    ));
    let b = board.clone();
    table.add_snapshot(snapshot("tasks", move |conn| {
        let mut tasks: Vec<TaskView> = Vec::new();
        for project in project::all(conn)? {
            // A broken config must not hide the board: such a project's
            // tasks show without keys.
            let key = keys::project_key(&project).unwrap_or_default();
            let model = status_model(std::path::Path::new(&project.path)).unwrap_or_default();
            b.read(conn, &project, |state, pending| {
                let index = Related::of(state, &model);
                tasks.extend(
                    state
                        .tasks
                        .iter()
                        .filter(|(_, t)| !t.removed)
                        .map(|(id, t)| {
                            view(&project.id, &key, id, t, true, pending.contains(id))
                                .related_in(&index)
                        }),
                );
                Ok(())
            })?;
        }
        Ok(tasks)
    }));
    let b = board.clone();
    table.add_snapshot(snapshot("claims", move |conn| {
        let mut claims: Vec<ProjectClaim> = Vec::new();
        for project in project::all(conn)? {
            b.read(conn, &project, |state, _| {
                claims.extend(state.claims.values().map(|c| ProjectClaim {
                    project: project.id.clone(),
                    claim: c.clone(),
                }));
                Ok(())
            })?;
        }
        Ok(claims)
    }));
}
