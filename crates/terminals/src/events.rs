//! The events terminals emit, and the snapshot part they keep current.

use kernel::Write;
use kernel::methods::{MethodTable, event, snapshot};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Serialize;

use crate::store::{self, Terminal};

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TerminalEvent {
    pub terminal: Terminal,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Removed {
    /// The removed terminal's id.
    pub id: String,
}

pub fn register(table: &mut MethodTable) {
    table.add_event(event::<TerminalEvent>(
        "terminal.started",
        "A program started in a new terminal (or failed to: `state` is then `ended`).",
        "Append `terminal` to `terminals`.",
    ));
    table.add_event(event::<TerminalEvent>(
        "terminal.ended",
        "A terminal's program ended, was killed, or was lost with its holder.",
        "Replace the terminal whose `id` matches with `terminal`.",
    ));
    table.add_event(event::<TerminalEvent>(
        "terminal.changed",
        "Something about a terminal changed: it was kept, recovered with a new shell, \
         or its program reported a status.",
        "Replace the terminal whose `id` matches with `terminal`.",
    ));
    table.add_event(event::<Removed>(
        "terminal.removed",
        "A finished terminal was removed.",
        "Remove the terminal whose `id` matches from `terminals`.",
    ));
    table.add_snapshot(snapshot("terminals", store::list));
}

pub fn started(w: &mut Write<'_>, t: &Terminal) -> Result<(), RpcError> {
    w.emit(
        "terminal.started",
        &TerminalEvent {
            terminal: t.clone(),
        },
    )?;
    Ok(())
}

pub fn ended(w: &mut Write<'_>, t: &Terminal) -> Result<(), RpcError> {
    w.emit(
        "terminal.ended",
        &TerminalEvent {
            terminal: t.clone(),
        },
    )?;
    Ok(())
}

pub fn changed(w: &mut Write<'_>, t: &Terminal) -> Result<(), RpcError> {
    w.emit(
        "terminal.changed",
        &TerminalEvent {
            terminal: t.clone(),
        },
    )?;
    Ok(())
}

pub fn removed(w: &mut Write<'_>, id: &str) -> Result<(), RpcError> {
    w.emit("terminal.removed", &Removed { id: id.to_owned() })?;
    Ok(())
}
