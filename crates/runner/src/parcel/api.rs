//! The methods that carry a run to another computer.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::unpack::{How, project_here, unpack};
use super::{EXTENSION, Place, Source, held, link, pack};
use crate::model::{Mode, Run};
use crate::runtime::Runner;
use crate::start_on::may_send;
use crate::store;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ExportParams {
    /// The run's id.
    run: String,
    /// The file to write, or a folder to write it in. Relative paths are
    /// resolved against the caller's working directory before they are sent.
    file: String,
    /// Write over a file that is there.
    #[serde(default)]
    replace: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Exported {
    /// The run, which is over here.
    run: String,
    file: String,
    bytes: u64,
    /// What did not go along.
    notes: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ImportParams {
    /// The file `run.export` wrote.
    file: Option<String>,
    /// For another of your machines: the name of the parcel it sent.
    received: Option<String>,
    /// The project here, when it is not found by its repo: its id, name or
    /// folder.
    project: Option<String>,
    /// Leave the agent's conversation behind: a new agent goes on from the
    /// run's commits and files.
    #[serde(default)]
    fresh: bool,
    /// Who answers tool calls here. Left out: as it was, except that a run
    /// from a file never comes in with `bypassPermissions`.
    mode: Option<Mode>,
}

/// A run that goes on somewhere else now.
#[derive(Debug, Serialize, JsonSchema)]
struct Arrived {
    #[serde(flatten)]
    run: Run,
    /// What is not as it was.
    notes: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MoveParams {
    /// The run's id.
    run: String,
    /// The machine it goes on, as `machine list` names it.
    to: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BringParams {
    /// The run's id there, or the one it had here before it moved there.
    run: String,
    /// The machine it is on, as `machine list` names it.
    from: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RunParams {
    run: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Whence {
    source: Source,
    #[serde(default)]
    been: Vec<Place>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Found {
    /// The project's id here.
    project: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Kept {
    name: String,
    bytes: u64,
    notes: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PutParams {
    name: String,
    /// Where this piece starts: what is here already must end there.
    at: u64,
    /// Its bytes, base64.
    data: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Held {
    bytes: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetParams {
    name: String,
    at: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Piece {
    /// Its bytes, base64; empty past the end.
    data: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DropParams {
    name: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Dropped {
    dropped: bool,
}

/// Only the person moves a run: it reads their conversation and starts an
/// agent somewhere else.
fn person(ctx: &Ctx<'_>) -> Result<(), RpcError> {
    if may_send(ctx.caller) {
        return Ok(());
    }
    Err(RpcError::new(
        ErrorKind::Forbidden,
        "moving a run takes your own terminal or the app",
    ))
}

/// Where the export goes: over a file that is there only when told to.
fn target(asked: &str, run: &str, replace: bool) -> Result<PathBuf, RpcError> {
    let path = PathBuf::from(asked);
    if !path.is_absolute() {
        return Err(RpcError::invalid_params("`file` must be a whole path"));
    }
    let path = if path.is_dir() {
        path.join(format!("{run}.{EXTENSION}"))
    } else {
        path
    };
    if path.exists() && !replace {
        return Err(
            RpcError::conflict(format!("{} is there already", path.display()))
                .hint("Name another, or pass `--replace`."),
        );
    }
    if !path.parent().is_some_and(Path::is_dir) {
        return Err(RpcError::not_found(format!(
            "no folder for {}",
            path.display()
        )));
    }
    Ok(path)
}

fn export(runner: &Runner, ctx: &Ctx<'_>, p: &ExportParams) -> Result<Exported, RpcError> {
    person(ctx)?;
    let to = target(&p.file, &p.run, p.replace)?;
    let packed = pack::pack(runner, ctx.kernel, &p.run, "a file")?;
    std::fs::copy(&packed.path, &to)
        .and_then(|_| terminals::platform::make_private(&to))
        .map_err(|e| {
            RpcError::internal(format!("write {}: {e}", to.display()))
                .hint(format!("The run is in {}.", packed.path.display()))
        })?;
    let _ = std::fs::remove_file(&packed.path);
    Ok(Exported {
        run: p.run.clone(),
        file: to.to_string_lossy().into_owned(),
        bytes: packed.bytes,
        notes: packed.notes,
    })
}

fn import(runner: &Runner, ctx: &Ctx<'_>, p: ImportParams) -> Result<Arrived, RpcError> {
    person(ctx)?;
    let (path, linked) = match (&p.file, &p.received) {
        (Some(file), None) => (PathBuf::from(file), false),
        (None, Some(name)) => (held(runner, name)?, true),
        _ => return Err(RpcError::invalid_params("name the run's `file`")),
    };
    let bytes = std::fs::read(&path)
        .map_err(|e| RpcError::not_found(format!("read {}: {e}", path.display())))?;
    let how = How {
        project: p.project,
        fresh: p.fresh,
        mode: p.mode,
        linked,
    };
    let (run, notes) = unpack(runner, ctx.kernel, &bytes, &how)?;
    if linked {
        let _ = std::fs::remove_file(&path);
    }
    Ok(Arrived { run, notes })
}

fn with_notes(mut out: String, v: &Value) -> String {
    for note in v["notes"].as_array().into_iter().flatten() {
        out.push_str("\nNote: ");
        out.push_str(note.as_str().unwrap_or_default());
    }
    out
}

fn render(v: &Value) -> String {
    with_notes(crate::api::line(v), v)
}

pub(crate) fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(
        method(
            "run.export",
            "Put a run in a file, to go on with it on another computer.\n\n\
             Its agent stops here. The file holds the run's commits and uncommitted files, \
             its log, its task and its agent's conversation, so keep it to yourself. It \
             holds no sign-in, and nothing git ignores. Open it with `run.import`, here or \
             there.",
            move |ctx, p: ExportParams| export(&r, ctx, &p),
        )
        .positional(&["run", "file"])
        .paths(&["file"])
        .render(|v| {
            let file = v["file"].as_str().unwrap_or_default();
            with_notes(
                format!("{file}\nOn the other computer: dispatch-core run import <file>"),
                v,
            )
        }),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.import",
            "Go on with a run from another computer, from the file `run.export` wrote.\n\n\
             Its agent goes on here, in its conversation, under this computer's own sign-in, \
             which may be another account. Its project is found by its repo, and has to be here \
             already. Its task is the same one where both share a board, else a new one. Its \
             code is run here, by its agent and by the project's checks, so open only a file \
             you trust.",
            move |ctx, p: ImportParams| import(&r, ctx, p),
        )
        .positional(&["file"])
        .paths(&["file"])
        .render(render),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.move",
            "Move a run to another of your machines, where it goes on.\n\n\
             As `run.export` and `run.import`, over the link. If that machine does not take \
             it, it goes on here.",
            move |ctx, p: MoveParams| {
                person(ctx)?;
                let (run, notes) = link::send(&r, ctx.kernel, &p.run, &p.to)?;
                Ok(Arrived { run, notes })
            },
        )
        .positional(&["run"])
        .render(render),
    );
    let r = runner.clone();
    table.add(
        method(
            "run.bring",
            "Bring a run here from another of your machines, and go on with it.\n\n\
             `run.move`, asked from the other end: only one of the two has to reach the other.",
            move |ctx, p: BringParams| {
                person(ctx)?;
                let (run, notes) = link::fetch(&r, ctx.kernel, &p.run, &p.from)?;
                Ok(Arrived { run, notes })
            },
        )
        .positional(&["run"])
        .render(render),
    );
    between(table, runner);
}

/// What the two machines ask each other.
fn between(table: &mut MethodTable, runner: &Arc<Runner>) {
    let r = runner.clone();
    table.add(method(
        "run.parcelSource",
        "For `run.bring`: the project a run is in, as another machine can find it.",
        move |ctx, p: RunParams| {
            person(ctx)?;
            let (run, been) = ctx
                .kernel
                .read(|c| Ok((store::find(c, &p.run)?, store::spec(c, &p.run)?.been)))?;
            Ok(Whence {
                source: pack::source(&r, ctx.kernel, &run.project)?,
                been,
            })
        },
    ));
    let r = runner.clone();
    table.add(method(
        "run.parcelCheck",
        "For `run.move`: find a run's project here, or clone it, before the run stops.",
        move |ctx, p: Whence| {
            person(ctx)?;
            let project = project_here(&r, ctx.kernel, &p.source, &p.been, true)?;
            Ok(Found { project })
        },
    ));
    let r = runner.clone();
    table.add(method(
        "run.parcelPack",
        "For `run.bring`: stop a run and pack it, to be taken in pieces.",
        move |ctx, p: RunParams| {
            person(ctx)?;
            let packed = pack::pack(&r, ctx.kernel, &p.run, "another of your machines")?;
            Ok(Kept {
                name: packed.name,
                bytes: packed.bytes,
                notes: packed.notes,
            })
        },
    ));
    let r = runner.clone();
    table.add(method(
        "run.parcelPut",
        "For `run.move`: keep a piece of a packed run here.",
        move |ctx, p: PutParams| {
            person(ctx)?;
            let bytes = link::keep(&r, &p.name, p.at, &p.data)?;
            Ok(Held { bytes })
        },
    ));
    let r = runner.clone();
    table.add(method(
        "run.parcelGet",
        "For `run.bring`: a piece of a packed run.",
        move |ctx, p: GetParams| {
            person(ctx)?;
            let data = link::piece(&r, &p.name, p.at)?;
            Ok(Piece { data })
        },
    ));
    let r = runner.clone();
    table.add(method(
        "run.parcelDrop",
        "For `run.bring`: forget a packed run that arrived.",
        move |ctx, p: DropParams| {
            person(ctx)?;
            let dropped = std::fs::remove_file(held(&r, &p.name)?).is_ok();
            Ok(Dropped { dropped })
        },
    ));
}
