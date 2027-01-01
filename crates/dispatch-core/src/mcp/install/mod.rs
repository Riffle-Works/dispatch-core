//! `mcp install`, `mcp uninstall` and `mcp status`: put this program's MCP
//! server into an agent's own config, so the agent reaches the core as a
//! session with one command.
//!
//! The entry names this binary by its absolute path and carries only what
//! picks the core (`DISPATCH_CORE_HOME`, `DISPATCH_SESSION`), never a token:
//! the agent joins as a session of its own when it starts.

mod clients;
mod edit;
mod file;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use kernel::rpc::RpcError;
use serde_json::{Value, json};

use crate::commands::BIN;
use crate::output::Output;
use crate::paths::Paths;
use clients::{ALL, Client, Places};
use edit::Entry;

/// What an agent reached this way can do, said after an install.
const WHAT_NEXT: &str = "Start a new session of the agent to load it. Its Dispatch tools \
    include task_next and task_request (take or ask for work), msg_send and inbox_read \
    (mail), doc_* and memory_* (the project's docs and memory).";

/// `mcp install|uninstall|status [<client>...] [--project <dir>]`.
pub fn run(verb: &str, args: &[&str], out: Output) -> Result<(), RpcError> {
    let (names, project) = parse(args)?;
    let places = Places::from_env()?;
    let project = project.as_deref();
    match verb {
        "status" if names.is_empty() => status(&places, project, out),
        "install" if names.is_empty() => {
            list_found(&places, out);
            Ok(())
        }
        "install" | "uninstall" => {
            let install = verb == "install";
            let chosen = choose(&names, &places, project, install)?;
            let entry = entry()?;
            let mut results = Vec::new();
            for client in chosen {
                results.push(change(client, &places, project, install.then_some(&entry))?);
            }
            print_results(&results, install, out);
            Ok(())
        }
        _ => Err(RpcError::invalid_params(format!(
            "usage: {BIN} mcp {verb} [<client>...] [--project <dir>]"
        ))),
    }
}

fn parse(args: &[&str]) -> Result<(Vec<String>, Option<PathBuf>), RpcError> {
    let mut names = Vec::new();
    let mut project = None;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let dir = match *word {
            "--project" => Some(
                *words
                    .next()
                    .ok_or_else(|| RpcError::invalid_params("--project needs a folder"))?,
            ),
            w => w.strip_prefix("--project="),
        };
        if let Some(dir) = dir {
            let cwd = std::env::current_dir()
                .map_err(|e| RpcError::internal(format!("read the working directory: {e}")))?;
            project = Some(cwd.join(dir));
        } else if word.starts_with('-') {
            return Err(RpcError::invalid_params(format!("unknown option `{word}`")));
        } else {
            names.push((*word).to_owned());
        }
    }
    Ok((names, project))
}

/// The clients named; `all` is every one found (to install) or every one
/// that can hold the entry here (to uninstall).
fn choose(
    names: &[String],
    places: &Places,
    project: Option<&Path>,
    install: bool,
) -> Result<Vec<Client>, RpcError> {
    if names.iter().any(|n| n == "all") {
        let all: Vec<Client> = ALL
            .iter()
            .copied()
            .filter(|c| c.config(places, project).is_ok())
            .filter(|c| !install || project.is_some() || c.detected(places))
            .collect();
        if all.is_empty() {
            return Err(RpcError::not_found("no agent found on this machine")
                .hint(format!("Name one: {}.", clients::names().join(", "))));
        }
        return Ok(all);
    }
    let mut chosen = Vec::new();
    for name in names {
        let client = Client::parse(name)?;
        if !chosen.contains(&client) {
            chosen.push(client);
        }
    }
    Ok(chosen)
}

/// The server entry for this binary and this core.
fn entry() -> Result<Entry, RpcError> {
    let exe = std::env::current_exe()
        .map_err(|e| RpcError::internal(format!("find this program's path: {e}")))?;
    let paths = Paths::from_env()?;
    let mut env = BTreeMap::new();
    // The core's home is written when anything moved it from the default:
    // an agent started from a dock or a menu does not get this shell's env.
    let moved = ["DISPATCH_CORE_HOME", "XDG_DATA_HOME"]
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|s| !s.is_empty()));
    if moved && let Some(home) = paths.dir.parent() {
        env.insert(
            "DISPATCH_CORE_HOME".into(),
            home.to_string_lossy().into_owned(),
        );
    }
    if paths.session != "default" {
        env.insert("DISPATCH_SESSION".into(), paths.session);
    }
    Ok(Entry {
        command: exe.to_string_lossy().into_owned(),
        args: vec!["mcp".into()],
        env,
    })
}

/// Install (`entry` given) or uninstall one client: what changed.
fn change(
    client: Client,
    places: &Places,
    project: Option<&Path>,
    entry: Option<&Entry>,
) -> Result<Value, RpcError> {
    let path = client.config(places, project)?;
    let text = file::read(&path)?;
    let format = client.format();
    let refused = |e: String| {
        RpcError::invalid_params(format!("{}: {e}", path.display()))
            .hint("Fix the file by hand, then run this again. Nothing was written.")
    };
    let had = match &text {
        Some(t) => edit::current(format, t).map_err(refused)?.is_some(),
        None => false,
    };
    let new = match entry {
        Some(entry) => edit::with(format, text.as_deref(), entry).map_err(refused)?,
        None => match &text {
            Some(t) => edit::without(format, t).map_err(refused)?,
            None => None,
        },
    };
    let (change, backup) = match (new, entry.is_some(), had) {
        (None, true, _) => ("unchanged", None),
        (None, false, _) => ("absent", None),
        (Some(new), install, had) => {
            let backup = file::replace(&path, &new)?;
            let change = match (install, had) {
                (true, true) => "updated",
                (true, false) => "installed",
                (false, _) => "removed",
            };
            (change, backup)
        }
    };
    Ok(json!({
        "client": client.name(),
        "config": path,
        "change": change,
        "backup": backup,
    }))
}

fn print_results(results: &[Value], install: bool, out: Output) {
    let mut text = String::new();
    for r in results {
        let title =
            Client::parse(r["client"].as_str().unwrap_or_default()).map_or("?", Client::title);
        let config = r["config"].as_str().unwrap_or_default();
        let said = match r["change"].as_str().unwrap_or_default() {
            "installed" => format!("installed in {config}"),
            "updated" => format!("updated in {config}"),
            "unchanged" => format!("already installed in {config}"),
            "removed" => format!("removed from {config}"),
            _ => format!("not in {config}"),
        };
        let _ = writeln!(text, "{title}: {said}");
        if let Some(backup) = r["backup"].as_str() {
            let _ = writeln!(text, "  The old file is kept at {backup}");
        }
    }
    if install {
        text.push_str(WHAT_NEXT);
    }
    out.text(text.trim_end(), &json!({ "results": results }));
}

fn list_found(places: &Places, out: Output) {
    let found: Vec<&str> = ALL
        .iter()
        .filter(|c| c.detected(places))
        .map(|c| c.name())
        .collect();
    let text = if found.is_empty() {
        format!(
            "No agent found on this machine. Name one: {BIN} mcp install <{}>",
            clients::names().join("|")
        )
    } else {
        let mut text = format!("Found: {}.\n", found.join(", "));
        for name in &found {
            let _ = writeln!(text, "  {BIN} mcp install {name}");
        }
        let _ = write!(text, "Or every one at once: {BIN} mcp install all");
        text
    };
    out.text(&text, &json!({ "detected": found }));
}

fn status(places: &Places, project: Option<&Path>, out: Output) -> Result<(), RpcError> {
    let exe = std::env::current_exe().ok();
    let mut rows = Vec::new();
    let mut text = String::new();
    for client in ALL {
        let Ok(path) = client.config(places, project) else {
            continue;
        };
        let text_now = file::read(&path)?;
        let entry = text_now
            .as_deref()
            .and_then(|t| edit::current(client.format(), t).ok().flatten());
        let command = entry.as_ref().and_then(|e| e["command"].as_str());
        let current = command.is_some_and(|c| same_program(Path::new(c), exe.as_deref()));
        let detected = client.detected(places);
        let said = match (command, current, detected) {
            (Some(_), true, _) => "installed".to_owned(),
            (Some(c), false, _) => format!("installed, but runs {c}"),
            (None, _, true) => "not installed".to_owned(),
            (None, _, false) => "not found on this machine".to_owned(),
        };
        let _ = writeln!(
            text,
            "{:<15} {said}\n{:<15} {}",
            client.name(),
            "",
            path.display()
        );
        rows.push(json!({
            "client": client.name(),
            "detected": detected,
            "config": path,
            "configured": command.is_some(),
            "command": command,
            "current": current,
        }));
    }
    out.text(text.trim_end(), &json!({ "clients": rows }));
    Ok(())
}

fn same_program(a: &Path, b: Option<&Path>) -> bool {
    let Some(b) = b else { return false };
    a == b
        || matches!(
            (terminals::platform::canonical(a), terminals::platform::canonical(b)),
            (Ok(a), Ok(b)) if a == b
        )
}
