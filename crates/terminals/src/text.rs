//! Reading a terminal without attaching, and sending it text.

use std::sync::Arc;

use kernel::Kernel;
use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::runtime::{DEFAULT_COLS, DEFAULT_ROWS, Terminals, output_path};
use crate::screen::Screen;
use crate::store::{self, State};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ReadParams {
    /// The terminal's id or name.
    terminal: String,
    /// Also return up to this many lines from above the screen.
    #[serde(default)]
    history: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SendParams {
    /// The terminal's id or name.
    terminal: String,
    /// What to type. Sent as it is: control characters included.
    text: String,
    /// Press Enter after it.
    #[serde(default)]
    enter: bool,
}

/// What `terminal.read` answers.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Read {
    /// The terminal's id.
    pub id: String,
    pub state: State,
    /// Lines above the screen, oldest first: as many as asked for and kept.
    pub history: Vec<String>,
    /// The screen's lines, top to bottom, without trailing spaces.
    pub screen: Vec<String>,
    /// The cursor's row and column on the screen, from zero.
    pub cursor: [u16; 2],
    pub cols: u16,
    pub rows: u16,
    /// The window title the program set, if any.
    pub title: String,
}

/// What `terminal.send` answers.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Sent {
    /// Bytes written to the program's input.
    pub bytes: usize,
}

impl Terminals {
    /// The screen of a live terminal, or of a finished one from its saved
    /// output.
    pub fn read(&self, kernel: &Kernel, key: &str, history: usize) -> Result<Read, RpcError> {
        let t = kernel.read(|c| store::find(c, key))?;
        let (text, size, title) = if let Some(live) = self.get_live(&t.id) {
            let mut screen = live.screen();
            (
                screen.text(history),
                screen.size(),
                screen.title().to_owned(),
            )
        } else {
            let mut screen = Screen::new(DEFAULT_COLS, DEFAULT_ROWS);
            if let Ok(saved) = std::fs::read(output_path(&self.terminal_dir(&t.id))) {
                screen.feed(&saved);
            }
            (
                screen.text(history),
                screen.size(),
                screen.title().to_owned(),
            )
        };
        Ok(Read {
            id: t.id,
            state: t.state,
            history: text.history,
            screen: text.screen,
            cursor: [text.cursor.0, text.cursor.1],
            cols: size.0,
            rows: size.1,
            title,
        })
    }

    /// Everything kept of what terminal `id` shows, as plain text: live, or
    /// saved when it ended. Empty when nothing was.
    pub fn output(&self, id: &str) -> String {
        if let Some(live) = self.get_live(id) {
            return live.screen().unwrapped();
        }
        let mut screen = Screen::new(DEFAULT_COLS, DEFAULT_ROWS);
        if let Ok(saved) = std::fs::read(output_path(&self.terminal_dir(id))) {
            screen.feed(&saved);
        }
        screen.unwrapped()
    }

    /// Type `text` into a live terminal, then Enter when asked.
    pub fn send(
        &self,
        kernel: &Kernel,
        key: &str,
        text: &str,
        enter: bool,
    ) -> Result<Sent, RpcError> {
        let t = kernel.read(|c| store::find(c, key))?;
        let live = self.get_live(&t.id).ok_or_else(|| {
            RpcError::new(
                ErrorKind::Conflict,
                format!("terminal `{}` is not running", t.id),
            )
        })?;
        let mut bytes = text.as_bytes().to_vec();
        if enter {
            bytes.push(b'\r');
        }
        live.link().input(&bytes).map_err(|err| {
            RpcError::new(
                ErrorKind::Unavailable,
                format!("lost the holder of `{}`: {err}", t.id),
            )
        })?;
        Ok(Sent { bytes: bytes.len() })
    }
}

/// The screen as plain text for a person.
pub fn render(v: &serde_json::Value) -> String {
    let lines = |key: &str| -> Vec<String> {
        v[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l.as_str().map(str::to_owned))
            .collect()
    };
    let mut all = lines("history");
    let mut screen = lines("screen");
    while screen.last().is_some_and(String::is_empty) {
        screen.pop();
    }
    all.extend(screen);
    all.join("\n")
}

/// `terminal.read` and `terminal.send`.
pub(crate) fn register(table: &mut MethodTable, rt: &Arc<Terminals>) {
    let read = rt.clone();
    table.add(
        method(
            "terminal.read",
            "Read a terminal's screen as text, without attaching.\n\n\
             Works on running terminals and on finished ones until they are removed.",
            move |ctx, p: ReadParams| {
                let t = read.owned(ctx.kernel, ctx.caller, &p.terminal)?;
                read.read(ctx.kernel, &t.id, p.history)
            },
        )
        .positional(&["terminal"])
        .access(Access::Session)
        .render(render),
    );
    let send = rt.clone();
    table.add(
        method(
            "terminal.send",
            "Type text into a running terminal.",
            move |ctx, p: SendParams| {
                let t = send.owned(ctx.kernel, ctx.caller, &p.terminal)?;
                send.send(ctx.kernel, &t.id, &p.text, p.enter)
            },
        )
        .positional(&["terminal", "text"])
        .access(Access::Session)
        .render(|v| format!("Sent {} bytes.", v["bytes"])),
    );
}
