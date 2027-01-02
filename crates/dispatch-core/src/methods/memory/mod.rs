//! Memory methods: team memory in the project's line, personal memory on
//! this machine.
//!
//! The MCP (phase 3) maps its tools onto these: `memory_search` →
//! `memory.search`, `memory_read` → `memory.get`, `memory_save` →
//! `memory.save`, `memory_forget` → `memory.forget`. A run's prompt takes
//! `memory.prompt`.

mod handlers;
mod place;
mod remembered;
mod shelf;
mod types;

use std::path::Path;

use kernel::methods::{MethodDef, MethodTable, event, method, snapshot};
use kernel::rpc::RpcError;
use memory::rules::Op;

use crate::methods::caller::{acting_as, principal};
use crate::methods::project;
use crate::methods::task::board::{Board, cid_or_new};
use place::Place;
pub use remembered::remembered;
pub use shelf::emit;
use types::{
    DecideParams, DirParams, EntryList, EntryView, ForgetParams, GetParams, ListParams,
    MemoryChangedEvent, Moved, ProjectParams, Prompt, PromptParams, ProposalEvent, ProposalList,
    ProposalView, SaveParams, SearchParams,
};

fn add(table: &mut MethodTable, def: MethodDef) {
    table.add(def.cli_fills(&["project"]));
}

fn render_entries(v: &serde_json::Value) -> String {
    let list = v["entries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if list.is_empty() {
        return "no memory".into();
    }
    list.iter()
        .map(|e| {
            let x = &e["entry"];
            format!(
                "- {} {} · {}: {}",
                x["handle"].as_str().unwrap_or(""),
                x["kind"].as_str().unwrap_or(""),
                x["scope"].as_str().unwrap_or(""),
                x["title"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_saved(v: &serde_json::Value) -> String {
    match v["proposal"].as_str() {
        Some(p) if v["outcome"] == "proposed" => format!("Proposed as {p}; a person decides."),
        _ => format!(
            "{} {}",
            v["outcome"].as_str().unwrap_or(""),
            v["entry"]["entry"]["handle"].as_str().unwrap_or("")
        ),
    }
}

/// Add the memory methods, events, snapshot part and migrations.
pub fn register(table: &mut MethodTable, board: &Board) {
    let homes = board.homes.clone();
    table.add_migrations(shelf::MIGRATIONS);
    table.add_event(event::<MemoryChangedEvent>(
        "memory.changed",
        "A memory entry was saved, superseded or retired.",
        "Replace the entry with `entry.id` in `memory`, or add it.",
    ));
    table.add_event(event::<ProposalEvent>(
        "memory.proposal",
        "A memory proposal was opened or decided.",
        "Nothing in the snapshot; `memory.proposals` lists the open ones.",
    ));
    let h = homes.clone();
    table.add_snapshot(snapshot("memory", move |conn| {
        let mut all: Vec<MemoryChangedEvent> = Vec::new();
        for p in project::all(conn)? {
            h.with(&p.id, |log| {
                all.extend(
                    log.state()
                        .memory
                        .entries
                        .values()
                        .map(|e| MemoryChangedEvent {
                            project: Some(p.id.clone()),
                            entry: e.clone(),
                        }),
                );
                Ok(())
            })?;
        }
        all.extend(
            shelf::personal(conn)?
                .entries
                .into_values()
                .map(|e| MemoryChangedEvent {
                    project: e.project.clone(),
                    entry: e,
                }),
        );
        Ok(all)
    }));
    let board = board.clone();
    register_reads(table, &board);
    register_review(table, &board);
    register_writes(table, &board);
}

fn register_reads(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "memory.list",
            "List memory entries, active ones unless --all.",
            move |ctx, p: ListParams| {
                let place = Place::reading(ctx, p.project.as_deref())?;
                let now = kernel::now_ms();
                let recalled = ctx.kernel.read(shelf::recalls)?;
                let entries: Vec<EntryView> = shelf::entries(&b, ctx, &place)?
                    .iter()
                    .filter(|e| p.scope.is_none_or(|s| s == e.scope))
                    .map(|e| shelf::view(place.id(), e, &recalled, now))
                    .filter(|v| {
                        p.all
                            || (v.entry.status == memory::model::Status::Active
                                && v.decay != memory::decay::Decay::Expired)
                    })
                    .collect();
                Ok(EntryList { entries })
            },
        )
        .render(render_entries),
    );
    let b = board.clone();
    add(
        table,
        method(
            "memory.search",
            "Find memory by words; every word must appear.",
            move |ctx, p: SearchParams| {
                let place = Place::reading(ctx, p.project.as_deref())?;
                Ok(EntryList {
                    entries: handlers::search(&b, ctx, &place, &p)?,
                })
            },
        )
        .positional(&["query"])
        .render(render_entries),
    );
    let b = board.clone();
    add(
        table,
        method(
            "memory.get",
            "Read one memory entry by `#handle` or id.",
            move |ctx, p: GetParams| {
                let place = Place::reading(ctx, p.project.as_deref())?;
                let now = kernel::now_ms();
                let all = shelf::entries(&b, ctx, &place)?;
                let wanted = p.entry.trim().to_uppercase();
                let e = all
                    .iter()
                    .find(|e| e.id == p.entry.trim() || e.handle == wanted)
                    .ok_or_else(|| RpcError::not_found(format!("no memory entry `{}`", p.entry)))?;
                ctx.kernel
                    .write(|w| shelf::recall(w.conn(), std::slice::from_ref(&e.id), now))?;
                let recalled = ctx.kernel.read(shelf::recalls)?;
                Ok(shelf::view(place.id(), e, &recalled, now))
            },
        )
        .positional(&["entry"])
        .render(|v| {
            format!(
                "{}\n\n{}",
                v["entry"]["title"].as_str().unwrap_or(""),
                v["entry"]["body"].as_str().unwrap_or("")
            )
        }),
    );
}

fn register_review(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "memory.proposals",
            "List open memory proposals, which wait for a person.",
            move |ctx, p: ProjectParams| {
                let project = Board::project(ctx, &p.project)?;
                let proposals = b.look(ctx, &project, |shown| {
                    Ok(shown
                        .memory
                        .proposals
                        .values()
                        .filter(|q| q.state == memory::rules::ProposalState::Open)
                        .map(|q| ProposalView {
                            project: project.id.clone(),
                            proposal: q.clone(),
                        })
                        .collect())
                })?;
                Ok(ProposalList { proposals })
            },
        ),
    );
    let b = board.clone();
    add(
        table,
        method(
            "memory.prompt",
            "The `## Memory` section of a task's prompt.",
            move |ctx, p: PromptParams| {
                let place = Place::of(ctx, Board::project(ctx, &p.project)?);
                Ok(Prompt {
                    text: handlers::prompt(&b, ctx, &place, &p.task, p.tools.unwrap_or(true))?,
                })
            },
        )
        .positional(&["task"])
        .render(|v| {
            v["text"]
                .as_str()
                .unwrap_or("(no memory reaches this task)")
                .to_owned()
        }),
    );
}

fn register_writes(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "memory.save",
            "Save a lesson.\n\nA person's team lesson is memory at once; a run's or \
             agent's is proposed and waits for a person. Personal memory stays on this machine.\n\n\
             The Overseer saves what its person asks it to remember, with scope `personal`: \
             `title` and `body` repeat their own words.",
            move |ctx, p: SaveParams| {
                let scope = p.scope.unwrap_or(memory::Scope::Team);
                let place = Place::saving(ctx, p.project.as_deref(), scope)?;
                handlers::save(&b, ctx, &place, p)
            },
        )
        .positional(&["title"])
        .render(render_saved),
    );
    let b = board.clone();
    add(
        table,
        method(
            "memory.forget",
            "Retire a memory entry. A run's or agent's request for a team entry is proposed.",
            move |ctx, p: ForgetParams| {
                let place = Place::of(ctx, Board::project(ctx, &p.project)?);
                let reason =
                    memory::model::check_reason(&p.reason).map_err(RpcError::invalid_params)?;
                let scope = shelf::locate(&b, ctx, &place, &p.entry)?;
                let op = Op::Retire {
                    entry: p.entry,
                    reason,
                };
                let (cid, author) = (cid_or_new(p.cid), acting_as(ctx, p.author)?);
                handlers::write(&b, ctx, &place, scope, (&cid, &author), op)
            },
        )
        .positional(&["entry", "reason"])
        .render(render_saved),
    );
    let b = board.clone();
    add(
        table,
        method(
            "memory.decide",
            "Approve or reject a memory proposal. Only a person can.",
            move |ctx, p: DecideParams| {
                let place = Place::of(ctx, Board::project(ctx, &p.project)?);
                let op = Op::Decide {
                    proposal: p.proposal,
                    approve: p.approve,
                    reason: p.reason,
                };
                let cid = cid_or_new(p.cid);
                handlers::write(
                    &b,
                    ctx,
                    &place,
                    memory::Scope::Team,
                    (&cid, &principal(ctx)),
                    op,
                )
            },
        )
        .positional(&["proposal"])
        .render(render_saved),
    );
    let b = board.clone();
    add(
        table,
        method(
            "memory.export",
            "Write memory into an agent's memory folder: a file per entry and a MEMORY.md index.",
            move |ctx, p: DirParams| -> Result<Moved, RpcError> {
                let place = Place::of(ctx, Board::project(ctx, &p.project)?);
                handlers::export(&b, ctx, &place, Path::new(&p.dir))
            },
        )
        .positional(&["dir"])
        .paths(&["dir"]),
    );
    let b = board.clone();
    add(
        table,
        method(
            "memory.import",
            "Read an agent's memory folder into personal memory. Importing again changes nothing.",
            move |ctx, p: DirParams| -> Result<Moved, RpcError> {
                let place = Place::of(ctx, Board::project(ctx, &p.project)?);
                handlers::import(&b, ctx, &place, Path::new(&p.dir), p.author)
            },
        )
        .positional(&["dir"])
        .paths(&["dir"]),
    );
}
