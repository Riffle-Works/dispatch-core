//! Printing results and errors.
//!
//! A person at a terminal gets text; a program gets JSON. `--json` asks for
//! JSON results. Errors are JSON whenever `--json` is set or stderr is not a
//! terminal, so a script that pipes the output can read why a command failed.

use std::io::IsTerminal;

use kernel::methods::Render;
use kernel::rpc::RpcError;
use serde_json::{Value, json};

/// How this command prints.
#[derive(Debug, Clone, Copy)]
pub struct Output {
    pub json: bool,
}

impl Output {
    /// Print a result, with `render` when a person is reading.
    pub fn result(self, value: &Value, render: Option<Render>) {
        match render {
            Some(render) if !self.json => println!("{}", render(value)),
            _ if self.json => println!("{value}"),
            _ => println!(
                "{}",
                serde_json::to_string_pretty(value).unwrap_or_default()
            ),
        }
    }

    /// Print plain text, or `value` under `--json`.
    pub fn text(self, text: &str, value: &Value) {
        if self.json {
            println!("{value}");
        } else {
            println!("{text}");
        }
    }

    /// Print an error to stderr.
    pub fn error(self, err: &RpcError) {
        if self.json || !std::io::stderr().is_terminal() {
            let body = json!({ "error": {
                "kind": err.kind.as_str(),
                "message": err.message,
                "hint": err.hint,
            }});
            eprintln!("{body}");
        } else {
            eprintln!("error: {}\nhint: {}", err.message, err.hint);
        }
    }
}
