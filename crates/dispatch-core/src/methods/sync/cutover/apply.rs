//! Carry out an import plan through the core's own methods (`person.set`,
//! `label.create`, `project.statuses.set`, `task.create`, `task.set`,
//! `task.link`), so access checks and history apply as for a person. A
//! document becomes a team doc through the doc rules, which keep its
//! origin, so a later import finds it. A cycle has no method that takes its number, so it is written through
//! the collection, as `cycle.advance` does; a comment from Linear is the
//! sync's fenced comment record.
//!
//! A new person is written through the collection too, under the check
//! `person.invite` makes, but without its join link: in a team an invite
//! mints a one-time link for a device, and an import must not leave
//! links nobody asked for. Whoever joins is invited as usual.

use home::rules::{Ack, Command};
use integrate::linear::plan::{Plan, Step, origin_of};
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::methods::collection;
use crate::methods::project::Project;
use crate::methods::sync::importing::Ticket;
use crate::methods::sync::importing::progress::rest_after;
use crate::methods::task::board::{Board, refused};

/// What applying a plan did.
#[derive(Debug, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Applied {
    /// Steps carried out.
    pub done: usize,
    /// Each step that failed, and why. The rest still ran.
    pub errors: Vec<String>,
    /// Stopped by `linear.import.cancel` before every step ran.
    pub cancelled: bool,
}

fn with_project(mut params: Value, project: &Project) -> Value {
    params["project"] = Value::from(project.id.as_str());
    params
}

fn one(board: &Board, ctx: &Ctx<'_>, project: &Project, step: &Step) -> Result<(), RpcError> {
    let call = |method: &str, params: Value| {
        ctx.kernel
            .call(ctx.caller, method, with_project(params, project))
            .map(|_| ())
    };
    match step {
        Step::Statuses { statuses } => {
            call("project.statuses.set", json!({ "statuses": statuses }))
        }
        Step::Person {
            exists: true,
            params,
            ..
        } => call("person.set", params.clone()),
        Step::Person { handle, params, .. } => add_person(board, ctx, project, handle, params),
        Step::Label { params } => call("label.create", params.clone()),
        Step::Cycle { id, value } => collection::write(
            board,
            ctx,
            project,
            "cycle",
            id,
            json!({ "op": "put", "value": value }),
        )
        .map(|_| ()),
        Step::Create { params, .. } => call("task.create", params.clone()),
        Step::Set { id, fields } => call("task.set", json!({ "id": id, "fields": fields })),
        Step::Link { id, url, title } => {
            call("task.link", json!({ "id": id, "url": url, "title": title }))
        }
        Step::Comment { id, entry } => {
            // The command id is the comment's, so a retry appends it once.
            let cid = format!("lin-{}", entry["external"].as_str().unwrap_or(""));
            let ack = board.submit_as(
                ctx,
                project,
                &cid,
                super::super::local::ACTOR,
                &Command::Append {
                    id: id.clone(),
                    kind: "comment".into(),
                    entry: entry.clone(),
                },
            )?;
            match ack {
                Ack::Refused(r) => Err(refused(r)),
                _ => Ok(()),
            }
        }
        Step::Doc {
            id,
            title,
            body,
            parent,
            links,
        } => crate::methods::doc::import(
            board,
            ctx,
            project,
            &crate::methods::doc::Imported {
                origin: origin_of(id),
                title,
                body,
                parent: parent.as_deref().map(origin_of),
                links,
                by: super::super::local::ACTOR,
            },
        ),
    }
}

/// A person from Linear, as `person.invite` checks one, and no join link.
fn add_person(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    handle: &str,
    params: &Value,
) -> Result<(), RpcError> {
    crate::methods::caller::check_manage(ctx, project)?;
    if !home::people::valid_handle(handle) {
        return Err(RpcError::invalid_params(format!(
            "`{handle}` is not a handle"
        )));
    }
    let mut value = params.clone();
    value["handle"] = Value::from(handle);
    collection::write(
        board,
        ctx,
        project,
        home::people::PERSON,
        handle,
        json!({ "op": "put", "value": value }),
    )
    .map(|_| ())
}

fn what(step: &Step) -> String {
    match step {
        Step::Statuses { .. } => "statuses".into(),
        Step::Person { handle, .. } => format!("person {handle}"),
        Step::Label { params } => format!("label {}", params["name"].as_str().unwrap_or("")),
        Step::Cycle { id, .. } => format!("cycle {id}"),
        Step::Create { id, .. } | Step::Set { id, .. } => format!("task {id}"),
        Step::Link { id, url, .. } => format!("link {url} on {id}"),
        Step::Comment { id, .. } => format!("comment on {id}"),
        Step::Doc { id, title, .. } => format!("document {title} ({id})"),
    }
}

/// Steps written per transaction: a page.
pub const PAGE: usize = 100;

/// Run every step in order, a page per transaction (see [`saved`]).
pub fn apply(board: &Board, ctx: &Ctx<'_>, project: &Project, plan: &Plan) -> Applied {
    saved(board, ctx, project, plan, None)
}

/// Run every step in order. A step that fails is reported and the rest
/// still run: a later import plans it again. Each page of [`PAGE`] steps
/// is one transaction in the core's store and one in the project's log.
/// A plan of more than one page keeps the board's own events quiet and
/// tells subscribers with one [`reset`] once it is over, instead of an
/// event per change. After each page the import rests as long as the page
/// took, and `ticket` hears how far it is and may cancel it between pages.
///
/// [`reset`]: crate::methods::sync::importing::reset
pub fn saved(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    plan: &Plan,
    ticket: Option<&Ticket>,
) -> Applied {
    let mut out = Applied::default();
    let quietly = plan.steps.len() > PAGE;
    let pages = plan.steps.chunks(PAGE);
    let last = pages.len();
    for (n, page) in pages.enumerate() {
        if ticket.is_some_and(Ticket::cancelled) {
            out.cancelled = true;
            break;
        }
        let started = std::time::Instant::now();
        let errors_before = out.errors.len();
        let quiet = |e: &kernel::events::Event| {
            quietly && e.data.get("project").and_then(Value::as_str) == Some(project.id.as_str())
        };
        let written = ctx.kernel.batch(quiet, || {
            let log = project.home.is_none();
            if log {
                board.homes.with(&project.id, |l| l.begin())?;
            }
            for step in page {
                match one(board, ctx, project, step) {
                    Ok(()) => out.done += 1,
                    Err(e) => out.errors.push(format!("{}: {}", what(step), e.message)),
                }
            }
            if log {
                board.homes.with(&project.id, |l| l.commit())?;
            }
            Ok(())
        });
        if let Err(e) = written {
            out.errors.push(format!("saving a page: {}", e.message));
        }
        if let Some(t) = ticket {
            t.update(kernel::now_ms(), |p| {
                p.done += page.len() as u64;
                for e in &out.errors[errors_before..] {
                    p.error(e.clone());
                }
            });
        }
        if n + 1 < last {
            std::thread::sleep(rest_after(started.elapsed()));
        }
    }
    if quietly && out.done > 0 {
        let reset = crate::methods::sync::importing::reset(ctx.kernel, &project.id);
        if let Err(e) = reset {
            out.errors
                .push(format!("telling subscribers: {}", e.message));
        }
    }
    out
}
