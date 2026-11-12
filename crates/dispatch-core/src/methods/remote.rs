//! Using your other machines from this one: one call forwarded to a
//! machine (`--on box` in the CLI), the terminals of every machine in one
//! list, and reading or writing a file on a machine.

use std::sync::Arc;

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::links::Links;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CallParams {
    machine: String,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Everywhere {
    /// This machine's terminals as they are, then each reachable machine's,
    /// each id written `machine/id`.
    terminals: Vec<Value>,
    /// Machines that could not be asked, and why.
    unreachable: Vec<Value>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FileReadParams {
    /// An absolute path on this machine.
    path: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct FileText {
    path: String,
    text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FileWriteParams {
    /// An absolute path on this machine.
    path: String,
    text: String,
}

/// The most a file call reads or writes.
const MAX_FILE: u64 = 4 * 1024 * 1024;

fn absolute(path: &str) -> Result<&std::path::Path, RpcError> {
    let p = std::path::Path::new(path);
    if p.is_absolute() {
        Ok(p)
    } else {
        Err(RpcError::invalid_params("give an absolute path"))
    }
}

fn read_file(p: &FileReadParams) -> Result<FileText, RpcError> {
    let path = absolute(&p.path)?;
    let size = std::fs::metadata(path)
        .map_err(|e| RpcError::not_found(format!("{}: {e}", p.path)))?
        .len();
    if size > MAX_FILE {
        return Err(RpcError::invalid_params(format!(
            "{} is larger than {MAX_FILE} bytes",
            p.path
        )));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| RpcError::invalid_params(format!("{}: {e}", p.path)))?;
    Ok(FileText {
        path: p.path.clone(),
        text,
    })
}

fn write_file(p: &FileWriteParams) -> Result<FileText, RpcError> {
    let path = absolute(&p.path)?;
    if p.text.len() as u64 > MAX_FILE {
        return Err(RpcError::invalid_params(format!(
            "the text is larger than {MAX_FILE} bytes"
        )));
    }
    std::fs::write(path, &p.text)
        .map_err(|e| RpcError::invalid_params(format!("{}: {e}", p.path)))?;
    Ok(FileText {
        path: p.path.clone(),
        text: String::new(),
    })
}

/// This machine's terminals and every reachable machine's, prefixed.
fn everywhere(ctx: &Ctx<'_>, links: &Links) -> Result<Everywhere, RpcError> {
    let caller = ctx.caller;
    let mine = ctx.kernel.call(caller, "terminal.list", json!({}))?;
    let mut terminals: Vec<Value> = mine["terminals"].as_array().cloned().unwrap_or_default();
    let mut unreachable = Vec::new();
    let names: Vec<String> = ctx.kernel.read(|conn| {
        let mut stmt = conn.prepare("SELECT name FROM machines ORDER BY name")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    })?;
    for name in names {
        match links.call(&name, "terminal.list", json!({})) {
            Ok(theirs) => {
                for mut t in theirs["terminals"].as_array().cloned().unwrap_or_default() {
                    if let Some(id) = t["id"].as_str().map(|id| format!("{name}/{id}")) {
                        t["id"] = Value::from(id);
                    }
                    t["machine"] = Value::from(name.clone());
                    terminals.push(t);
                }
            }
            Err(err) => unreachable.push(json!({ "machine": name, "error": err.message })),
        }
    }
    Ok(Everywhere {
        terminals,
        unreachable,
    })
}

pub fn register(table: &mut MethodTable, links: &Arc<Links>) {
    let l = links.clone();
    table.add(method(
        "machine.call",
        "Call a method on one of your other machines and return its answer.\n\nThe CLI's \
         `--on <machine>` is this.",
        move |_ctx, p: CallParams| l.call(&p.machine, &p.method, p.params),
    ));
    let l = links.clone();
    table.add(method(
        "machine.terminals",
        "Every terminal on this machine and on your other machines, in one list.",
        move |ctx, _: NoParams| everywhere(ctx, &l),
    ));
    table.add(method(
        "file.read",
        "Read a text file on this machine.",
        |_ctx, p: FileReadParams| read_file(&p),
    ));
    table.add(method(
        "file.write",
        "Write a text file on this machine.",
        |_ctx, p: FileWriteParams| write_file(&p),
    ));
}
