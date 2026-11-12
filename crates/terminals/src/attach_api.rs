//! `terminal.attach` and the calls an attached viewer makes.

use std::sync::Arc;

use base64::Engine as _;
use kernel::methods::{MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::attach::{DEFAULT_BACKLOG, Options};
use crate::frame::Size;
use crate::runtime::Terminals;

const ATTACH_DOC: &str = "\
Attach to a running terminal: see its screen, then everything it prints.

Answers with an `attach` id, then sends notifications on this connection:

- `terminal.output` `{attach, data, repaint}`: `data` is base64 bytes for your \
terminal. The first one is the current screen. `repaint: true` means you fell \
more than `backlog` bytes behind: the held output was dropped and this redraws \
the screen from scratch.
- `terminal.closed` `{attach, reason, exitCode}`: `reason` is `detached` or \
`ended`. Nothing follows it.

Type with `terminal.input`, and send `terminal.resize` and `terminal.focus` as \
they change; the last viewer to act sets the terminal's size. With `window`, \
send `terminal.credit` for the bytes you have written out; output waits for \
credit. A stalled viewer never holds up the program or other viewers.

Needs a connection that can stream (the socket, `connect`, a WebSocket).";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AttachParams {
    /// The terminal's id or name.
    terminal: String,
    /// Your terminal's width, applied unless `observe`.
    cols: Option<u16>,
    /// Your terminal's height, applied unless `observe`.
    rows: Option<u16>,
    /// Watch only: never type, resize or report focus.
    #[serde(default)]
    observe: bool,
    /// Turn on flow control with this many bytes of credit.
    window: Option<u64>,
    /// Output held for you before a repaint replaces it (default 4 MiB).
    backlog: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct InputParams {
    /// The attachment's id.
    attach: String,
    /// What to type, as text.
    text: Option<String>,
    /// What to type, as base64 bytes (for input that is not UTF-8).
    data: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ResizeParams {
    /// The attachment's id.
    attach: String,
    cols: u16,
    rows: u16,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FocusParams {
    /// The attachment's id.
    attach: String,
    /// Whether your window has focus now.
    focused: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CreditParams {
    /// The attachment's id.
    attach: String,
    /// Bytes you have written out since your last credit.
    bytes: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DetachParams {
    /// The attachment's id.
    attach: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Done {
    /// Always true.
    ok: bool,
}

const DONE: Done = Done { ok: true };

fn size(cols: u16, rows: u16) -> Result<Size, RpcError> {
    if cols == 0 || rows == 0 {
        return Err(RpcError::invalid_params("a terminal is at least 1 by 1"));
    }
    Ok(Size { cols, rows })
}

fn input_bytes(p: InputParams) -> Result<Vec<u8>, RpcError> {
    match (p.text, p.data) {
        (Some(text), None) => Ok(text.into_bytes()),
        (None, Some(data)) => base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|err| RpcError::invalid_params(format!("`data` is not base64: {err}"))),
        _ => Err(RpcError::invalid_params("give `text` or `data`")),
    }
}

pub(crate) fn register(table: &mut MethodTable, rt: &Arc<Terminals>) {
    let attach = rt.clone();
    table.add(method(
        "terminal.attach",
        ATTACH_DOC,
        move |ctx, p: AttachParams| {
            let slot = ctx.stream.ok_or_else(|| {
                RpcError::new(ErrorKind::Unavailable, "this transport cannot stream")
                    .hint("Attach over the socket, `dispatch-core connect`, or a WebSocket.")
            })?;
            let size = match (p.cols, p.rows) {
                (Some(cols), Some(rows)) => Some(size(cols, rows)?),
                _ => None,
            };
            let options = Options {
                size,
                observe: p.observe,
                window: p.window,
                backlog: p.backlog.map_or(DEFAULT_BACKLOG, |b| {
                    usize::try_from(b).unwrap_or(usize::MAX)
                }),
            };
            let (attached, task) = attach.attach(&p.terminal, ctx.kernel, options)?;
            slot.spawn(task);
            Ok(attached)
        },
    ));
    let input = rt.clone();
    table.add(method(
        "terminal.input",
        "Type into a terminal you attached to.",
        move |_, p: InputParams| {
            let id = p.attach.clone();
            input.input(&id, &input_bytes(p)?).map(|()| DONE)
        },
    ));
    let resize = rt.clone();
    table.add(method(
        "terminal.resize",
        "Tell a terminal you attached to your new size.",
        move |_, p: ResizeParams| {
            resize
                .resize_viewer(&p.attach, size(p.cols, p.rows)?)
                .map(|()| DONE)
        },
    ));
    let focus = rt.clone();
    table.add(method(
        "terminal.focus",
        "Tell a terminal you attached to that your window gained or lost focus.",
        move |_, p: FocusParams| focus.focus(&p.attach, p.focused).map(|()| DONE),
    ));
    let credit = rt.clone();
    table.add(method(
        "terminal.credit",
        "Give an attachment with a `window` more credit.",
        move |_, p: CreditParams| credit.credit(&p.attach, p.bytes).map(|()| DONE),
    ));
    let detach = rt.clone();
    table.add(method(
        "terminal.detach",
        "Detach from a terminal. Its program keeps running.",
        move |_, p: DetachParams| detach.detach(&p.attach).map(|()| DONE),
    ));
}
