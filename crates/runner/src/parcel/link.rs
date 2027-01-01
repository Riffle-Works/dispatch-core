//! A parcel between two linked machines, either way: whichever of the two
//! reaches the other does the asking.

use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::{Value, json};

use super::unpack::How;
use super::{held, pack, refusal, unpack};
use crate::model::Run;
use crate::runtime::Runner;
use crate::store;

/// How much goes in one message.
pub const PIECE: usize = 512 * 1024;
/// The largest parcel taken from another machine.
const LARGEST: u64 = 2 * 1024 * 1024 * 1024;

fn ask(
    runner: &Runner,
    kernel: &Kernel,
    machine: &str,
    method: &str,
    params: &Value,
) -> Result<Value, RpcError> {
    let call = json!({ "machine": machine, "method": method, "params": params });
    runner.op(kernel, "machine.call", call).map_err(|e| {
        if e.kind == ErrorKind::MethodNotFound {
            return RpcError::new(
                ErrorKind::Incompatible,
                format!("`{machine}` runs a Dispatch that cannot take runs"),
            )
            .hint("Update Dispatch there.");
        }
        e
    })
}

fn run_of(v: &Value, machine: &str) -> Result<Run, RpcError> {
    let mut run: Run = serde_json::from_value(v.clone()).map_err(|e| {
        RpcError::internal(format!(
            "`{machine}` answered a run this core cannot read: {e}"
        ))
    })?;
    run.machine = Some(machine.to_owned());
    Ok(run)
}

fn notes(v: &Value) -> Vec<String> {
    serde_json::from_value(v["notes"].clone()).unwrap_or_default()
}

/// Send run `id` to `machine`, where it goes on.
pub fn send(
    runner: &Runner,
    kernel: &Kernel,
    id: &str,
    machine: &str,
) -> Result<(Run, Vec<String>), RpcError> {
    let run = kernel.read(|c| store::find(c, id))?;
    if let Some(why) = refusal(&run, Path::new(&run.worktree.path).is_dir()) {
        return Err(RpcError::new(ErrorKind::Conflict, why));
    }
    // Before anything stops: that machine has the project, or gets it.
    let source = pack::source(runner, kernel, &run.project)?;
    let been = kernel.read(|c| store::spec(c, id))?.been;
    ask(
        runner,
        kernel,
        machine,
        "run.parcelCheck",
        &json!({ "source": source, "been": been }),
    )?;
    let packed = pack::pack(runner, kernel, id, machine)?;
    let sent = put(runner, kernel, machine, &packed.name, &packed.path);
    let opened = sent.and_then(|()| {
        ask(
            runner,
            kernel,
            machine,
            "run.import",
            &json!({ "received": packed.name }),
        )
        .map_err(|e| (e.kind == ErrorKind::Unavailable, e))
    });
    match opened {
        Ok(answer) => {
            let _ = std::fs::remove_file(&packed.path);
            let mut all = packed.notes;
            all.extend(notes(&answer));
            Ok((run_of(&answer, machine)?, all))
        }
        // No answer is not a no: it may be working there already.
        Err((true, e)) => Err(RpcError::new(
            ErrorKind::Unavailable,
            format!(
                "`{machine}` has the run but did not say it goes on there: {}",
                e.message
            ),
        )
        .hint(format!(
            "See `dispatch-core run list --everywhere`. If it is not there: `dispatch-core run \
             import {}`.",
            packed.path.display()
        ))),
        Err((false, e)) => Err(back(runner, kernel, &packed.path, machine, &e)),
    }
}

/// The other machine did not take it: it goes on here again.
fn back(runner: &Runner, kernel: &Kernel, path: &Path, machine: &str, e: &RpcError) -> RpcError {
    let how = How {
        linked: true,
        ..How::default()
    };
    let again = std::fs::read(path)
        .map_err(|e| RpcError::internal(e.to_string()))
        .and_then(|bytes| unpack::unpack(runner, kernel, &bytes, &how));
    let why = format!("`{machine}` did not take the run: {}", e.message);
    match again {
        Ok((run, _)) => {
            let _ = std::fs::remove_file(path);
            RpcError::new(e.kind, format!("{why}. It goes on here as {}", run.id))
        }
        Err(_) => RpcError::new(e.kind, why).hint(format!(
            "It is kept: `dispatch-core run import {}`.",
            path.display()
        )),
    }
}

/// Every piece of `path`, in turn. The error's flag is always false: until
/// the last piece is there, nothing can have started.
fn put(
    runner: &Runner,
    kernel: &Kernel,
    machine: &str,
    name: &str,
    path: &Path,
) -> Result<(), (bool, RpcError)> {
    let bytes = std::fs::read(path).map_err(|e| (false, RpcError::internal(e.to_string())))?;
    let mut at = 0;
    for piece in bytes.chunks(PIECE) {
        let params = json!({ "name": name, "at": at, "data": STANDARD.encode(piece) });
        ask(runner, kernel, machine, "run.parcelPut", &params).map_err(|e| (false, e))?;
        at += piece.len();
    }
    Ok(())
}

/// What `machine` calls run `id`: a run moved there from here has a new id,
/// and its branch still.
fn id_there(runner: &Runner, kernel: &Kernel, id: &str, machine: &str) -> Result<String, RpcError> {
    let Ok(here) = kernel.read(|c| store::find(c, id)) else {
        return Ok(id.to_owned());
    };
    let listed = ask(runner, kernel, machine, "run.list", &json!({ "all": true }))?;
    listed["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .rfind(|r| r["worktree"]["branch"] == here.worktree.branch.as_str())
        .and_then(|r| r["id"].as_str().map(str::to_owned))
        .ok_or_else(|| RpcError::not_found(format!("run {id} is not on `{machine}`")))
}

/// Take run `id` from `machine`, and go on with it here.
pub fn fetch(
    runner: &Runner,
    kernel: &Kernel,
    id: &str,
    machine: &str,
) -> Result<(Run, Vec<String>), RpcError> {
    let id = &id_there(runner, kernel, id, machine)?;
    let asked = ask(
        runner,
        kernel,
        machine,
        "run.parcelSource",
        &json!({ "run": id }),
    )?;
    let source = serde_json::from_value(asked["source"].clone())
        .map_err(|e| RpcError::internal(format!("`{machine}`'s project: {e}")))?;
    let been: Vec<super::Place> = serde_json::from_value(asked["been"].clone()).unwrap_or_default();
    unpack::project_here(runner, kernel, &source, &been, true)?;
    let packed = ask(
        runner,
        kernel,
        machine,
        "run.parcelPack",
        &json!({ "run": id }),
    )?;
    let name = packed["name"].as_str().unwrap_or_default().to_owned();
    let size = packed["bytes"].as_u64().unwrap_or_default();
    let taken = take(runner, kernel, machine, &name, size).and_then(|bytes| {
        let how = How {
            linked: true,
            ..How::default()
        };
        unpack::unpack(runner, kernel, &bytes, &how)
    });
    match taken {
        Ok((run, more)) => {
            let _ = ask(
                runner,
                kernel,
                machine,
                "run.parcelDrop",
                &json!({ "name": name }),
            );
            let mut all = notes(&packed);
            all.extend(more);
            Ok((run, all))
        }
        // It goes on where it was.
        Err(e) => {
            let again = ask(
                runner,
                kernel,
                machine,
                "run.import",
                &json!({ "received": name }),
            );
            let then = match again {
                Ok(v) => format!("It goes on there as {}", v["id"].as_str().unwrap_or("?")),
                Err(_) => "It is stopped there, and kept among its parcels".to_owned(),
            };
            Err(RpcError::new(
                e.kind,
                format!("not brought here: {}. {then}", e.message),
            ))
        }
    }
}

fn take(
    runner: &Runner,
    kernel: &Kernel,
    machine: &str,
    name: &str,
    size: u64,
) -> Result<Vec<u8>, RpcError> {
    if size > LARGEST {
        return Err(RpcError::conflict("the run is too large to bring"));
    }
    let mut out: Vec<u8> = Vec::new();
    while (out.len() as u64) < size {
        let params = json!({ "name": name, "at": out.len() });
        let piece = ask(runner, kernel, machine, "run.parcelGet", &params)?;
        let bytes = STANDARD
            .decode(piece["data"].as_str().unwrap_or_default())
            .map_err(|e| RpcError::internal(format!("a piece of the run: {e}")))?;
        if bytes.is_empty() {
            return Err(RpcError::internal("the run ended early on its way"));
        }
        out.extend(bytes);
    }
    Ok(out)
}

/// Here: keep a piece of a parcel another machine sends.
pub fn keep(runner: &Runner, name: &str, at: u64, data: &str) -> Result<u64, RpcError> {
    use std::io::Write as _;
    let path = held(runner, name)?;
    let bytes = STANDARD
        .decode(data)
        .map_err(|e| RpcError::invalid_params(format!("data: {e}")))?;
    let io = |e: std::io::Error| RpcError::internal(format!("keep the run: {e}"));
    if at == 0 {
        std::fs::write(&path, b"").map_err(io)?;
    }
    let has = std::fs::metadata(&path).map_err(io)?.len();
    if has != at {
        return Err(RpcError::conflict(format!(
            "{has} bytes are here, not {at}"
        )));
    }
    if at + bytes.len() as u64 > LARGEST {
        return Err(RpcError::conflict("the run is too large to take"));
    }
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .map_err(io)?;
    file.write_all(&bytes).map_err(io)?;
    Ok(at + bytes.len() as u64)
}

/// Here: a piece of a parcel another machine takes.
pub fn piece(runner: &Runner, name: &str, at: u64) -> Result<String, RpcError> {
    use std::io::{Read as _, Seek as _};
    let io = |e: std::io::Error| RpcError::not_found(format!("that run is not here: {e}"));
    let mut file = std::fs::File::open(held(runner, name)?).map_err(io)?;
    file.seek(std::io::SeekFrom::Start(at)).map_err(io)?;
    let mut out = Vec::new();
    file.take(PIECE as u64).read_to_end(&mut out).map_err(io)?;
    Ok(STANDARD.encode(out))
}
