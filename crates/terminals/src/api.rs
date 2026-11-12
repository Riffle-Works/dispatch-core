//! The `terminal.*` methods.

use std::path::Path;
use std::sync::Arc;

use kernel::methods::{MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::runtime::Terminals;
use crate::store::{self, New, Terminal};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RunParams {
    /// A shell command line, run with `/bin/sh -c`.
    command: Option<String>,
    /// The program and its arguments, run as they are. Instead of `command`.
    argv: Option<Vec<String>>,
    /// The folder to start in. Defaults to your home folder.
    cwd: Option<String>,
    /// A name to find it by, unique among running terminals.
    name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct TerminalList {
    terminals: Vec<Terminal>,
}

/// Add the terminal methods, events, snapshot part and migrations, served by
/// `rt`.
pub fn register(table: &mut MethodTable, rt: &Arc<Terminals>) {
    table.add_migrations(store::MIGRATIONS);
    crate::events::register(table);
    let run = rt.clone();
    table.add(
        method(
            "terminal.run",
            "Start a program in a new terminal that outlives the core.\n\n\
             Runs `command` with `/bin/sh -c`, or `argv` as given, or your shell when \
             neither is set. Answers once the program runs.",
            move |ctx, p: RunParams| {
                let new = New {
                    argv: argv(p.command, p.argv)?,
                    cwd: cwd(p.cwd.as_deref())?,
                    name: p.name.map(|n| check_name(&n)).transpose()?,
                    keep: false,
                };
                run.run(ctx.kernel, &new, Vec::new())
            },
        )
        .positional(&["command"])
        .paths(&["cwd"])
        .render(render_one),
    );
    table.add(
        method(
            "terminal.list",
            "List terminals: running ones and finished ones not yet removed.",
            |ctx, _: ListParams| {
                Ok(TerminalList {
                    terminals: ctx.kernel.read(store::list)?,
                })
            },
        )
        .render(render_list),
    );
}

fn argv(command: Option<String>, argv: Option<Vec<String>>) -> Result<Vec<String>, RpcError> {
    match (command, argv) {
        (Some(_), Some(_)) => Err(RpcError::invalid_params(
            "give `command` or `argv`, not both",
        )),
        (Some(command), None) => Ok(vec!["/bin/sh".into(), "-c".into(), command]),
        (None, Some(argv)) if argv.first().is_some_and(|p| !p.is_empty()) => Ok(argv),
        (None, Some(_)) => Err(RpcError::invalid_params("`argv` names no program")),
        (None, None) => Ok(vec![
            std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()),
        ]),
    }
}

fn cwd(raw: Option<&str>) -> Result<String, RpcError> {
    let path = match raw {
        Some(raw) => std::path::PathBuf::from(raw),
        None => std::env::home_dir().ok_or_else(|| RpcError::internal("no home folder"))?,
    };
    if !path.is_absolute() {
        return Err(RpcError::invalid_params(format!(
            "`{}` is not an absolute path",
            path.display()
        )));
    }
    if !Path::new(&path).is_dir() {
        return Err(RpcError::invalid_params(format!(
            "`{}` is not a folder",
            path.display()
        )));
    }
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| RpcError::invalid_params("the folder's path is not UTF-8"))
}

fn check_name(name: &str) -> Result<String, RpcError> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(name.to_owned())
    } else {
        Err(
            RpcError::invalid_params(format!("`{name}` is not a valid terminal name"))
                .hint("Use letters, digits, `-`, `_` and `.`, up to 64 characters."),
        )
    }
}

/// One line per terminal: id, state, folder and what runs in it.
pub(crate) fn line(t: &Value) -> String {
    let state = match t["state"].as_str() {
        Some("ended") => format!(
            "ended ({}{})",
            t["reason"].as_str().unwrap_or("?"),
            t["exitCode"]
                .as_u64()
                .map(|c| format!(", code {c}"))
                .unwrap_or_default()
        ),
        Some(state) => format!("{state}, pid {}", t["pid"]),
        None => "?".into(),
    };
    let argv: Vec<&str> = t["argv"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let shown = match argv.as_slice() {
        ["/bin/sh", "-c", command] => (*command).to_owned(),
        _ => argv.join(" "),
    };
    let name = t["name"]
        .as_str()
        .map(|n| format!(" ({n})"))
        .unwrap_or_default();
    format!(
        "{}{name}  {state}  {}  {shown}",
        t["id"].as_str().unwrap_or("?"),
        t["cwd"].as_str().unwrap_or("?"),
    )
}

fn render_one(v: &Value) -> String {
    line(v)
}

fn render_list(v: &Value) -> String {
    let lines: Vec<String> = v["terminals"]
        .as_array()
        .into_iter()
        .flatten()
        .map(line)
        .collect();
    if lines.is_empty() {
        "No terminals.".into()
    } else {
        lines.join("\n")
    }
}
