//! A Linear import that is light on the machine and says how far it is.
//!
//! One import runs at a time; another waits its turn (`queued`). An import
//! reads Linear page by page (`reading`), retrying a rate limit or a
//! network failure after a wait it reports; writes what it read a page of
//! steps per transaction, resting between pages so it keeps at most half a
//! core (`saving`); then pairs each issue with its task (`pairing`). The
//! board's own events stay quiet while it saves: subscribers hear
//! `linear.import.progress` at most twice a second and one `board.reset`
//! when the board is written. `linear.import.status` reads where each
//! import is; `linear.import.cancel` stops one at the end of its page.

mod jobs;
pub mod progress;
mod watch;

use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use kernel::Kernel;
use kernel::methods::{Ctx, MethodTable, event, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use jobs::{Imports, Ticket};
pub use progress::{Phase, Progress};
pub use watch::ImportWatch;

use crate::links::worker::BoardReset;
use crate::methods::task::board::Board;

/// Start an import of `project`, or say the one going.
pub fn start(board: &Board, project: &str) -> Result<Arc<Ticket>, RpcError> {
    board
        .homes
        .imports()
        .start(project, kernel::now_ms())
        .map(Arc::new)
        .map_err(|busy| {
            RpcError::conflict(format!(
                "an import of this project is already {}",
                phase_word(busy.0)
            ))
            .hint("Follow it with `dispatch-core linear import status`, or stop it with `linear import cancel`.")
        })
}

fn phase_word(phase: Phase) -> &'static str {
    match phase {
        Phase::Queued => "waiting its turn",
        Phase::Reading => "reading Linear",
        Phase::Saving => "saving",
        Phase::Pairing => "pairing issues with tasks",
        Phase::Done | Phase::Failed | Phase::Cancelled => "over",
    }
}

/// Run `f` (the import) while saying its progress: an event at most every
/// [`progress::SAY_EVERY_MS`] while it changes, and the last state once
/// `f` returns. An error `f` returns ends the import as failed, saying why.
pub fn said<T>(
    kernel: &Kernel,
    ticket: &Ticket,
    f: impl FnOnce() -> Result<T, RpcError>,
) -> Result<T, RpcError> {
    std::thread::scope(|s| {
        let (over, ended) = mpsc::channel::<()>();
        s.spawn(move || say(kernel, ticket, &ended));
        let out = f();
        if let Err(e) = &out {
            let now = kernel::now_ms();
            ticket.update(now, |p| p.error(e.message.clone()));
            ticket.finish(Phase::Failed, now);
        }
        drop(over);
        out
    })
}

/// Say the ticket's status whenever it changed and an event is due, until
/// `ended` closes; then say the last state if not said.
fn say(kernel: &Kernel, ticket: &Ticket, ended: &mpsc::Receiver<()>) {
    let mut pace = progress::Pace::default();
    let mut said = None;
    loop {
        let over = matches!(
            ended.recv_timeout(Duration::from_millis(100)),
            Err(RecvTimeoutError::Disconnected)
        );
        let Some((now, version)) = ticket.now() else {
            return;
        };
        if said != Some(version) && pace.due(kernel::now_ms(), over) {
            said = Some(version);
            let _ = kernel.write(|w| w.emit("linear.import.progress", &now));
        }
        if over {
            return;
        }
    }
}

/// Tell subscribers to read `project`'s board again: once, after an
/// import wrote it with its own events kept quiet.
pub fn reset(kernel: &Kernel, project: &str) -> Result<(), RpcError> {
    kernel.write(|w| {
        w.emit(
            "board.reset",
            &BoardReset {
                project: project.to_owned(),
            },
        )
        .map(|_| ())
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StatusParams {
    /// Only this project's import. Left out, every import this core ran
    /// since it started.
    project: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CancelParams {
    project: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Statuses {
    imports: Vec<Progress>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Cancelled {
    /// An import was going and was asked to stop.
    cancelled: bool,
    /// Its status as the cancel found it.
    import: Option<Progress>,
}

/// The imports the caller may see: `project`'s, refused unless the caller
/// reads it; or, with none named, each import whose project the caller
/// reads. A session sees its own project's; a project the caller may not
/// reach, or that is gone, is left out.
pub fn readable(
    ctx: &Ctx<'_>,
    imports: &Imports,
    project: Option<&str>,
) -> Result<Vec<Progress>, RpcError> {
    if let Some(name) = project {
        let id = Board::project_to_read(ctx, name)?.id;
        return Ok(imports.status(Some(&id)));
    }
    let mut seen = Vec::new();
    for import in imports.status(None) {
        match Board::project_to_read(ctx, &import.project) {
            Ok(_) => seen.push(import),
            Err(e) if matches!(e.kind, ErrorKind::Forbidden | ErrorKind::NotFound) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(seen)
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_event(event::<Progress>(
        "linear.import.progress",
        "How far a Linear import is: at most two a second while it runs, and its last state \
         when it ends.",
        "Replace what you show for `project`'s import with this.",
    ));
    let b = board.clone();
    table.add(method(
        "linear.import.status",
        "Where each Linear import is: queued, reading, saving or pairing, done of total, \
             errors, and a wait after Linear's rate limit or a network failure.",
        move |ctx: &Ctx<'_>, p: StatusParams| {
            Ok(Statuses {
                imports: readable(ctx, b.homes.imports(), p.project.as_deref())?,
            })
        },
    ));
    let b = board.clone();
    table.add(
        method(
            "linear.import.cancel",
            "Stop a project's Linear import at the end of its page. What was saved stays; \
             importing again carries on from there.",
            move |ctx: &Ctx<'_>, p: CancelParams| {
                let project = Board::project(ctx, &p.project)?;
                let import = b.homes.imports().cancel(&project.id, kernel::now_ms());
                Ok(Cancelled {
                    cancelled: import.is_some(),
                    import,
                })
            },
        )
        .cli_fills(&["project"]),
    );
}
