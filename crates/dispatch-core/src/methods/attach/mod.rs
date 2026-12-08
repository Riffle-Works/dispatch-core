//! Attachments and links on tasks (I1, I2): `task.attach` keeps a file
//! beside the project's log, named by its hash, and lists it in the task's
//! `attachments`; `task.detach` takes it off; `task.link` keeps a titled
//! URL in the task's `links`, once per URL.
//!
//! Registered in `methods/mod.rs` by step C0. What a list becomes is
//! decided in `home::assets`; this reads the file and the task and writes
//! the field, guarded by the field's revision so two writers never lose
//! each other's change.

use home::Command;
use home::assets::{self, Attachment, Link};
use home::model::Fields;
use kernel::methods::{Access, Ctx, MethodDef, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::methods::project::Project;
use crate::methods::task::board::{Board, applied, cid_or_new};
use crate::methods::task::types::TaskView;

/// Tries at writing a list another writer changed under us.
const TRIES: usize = 3;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AttachParams {
    pub project: String,
    /// The task's id.
    pub id: String,
    /// The file to attach. Refer to it in Markdown as `asset:<name>`.
    pub file: String,
    /// What to call it; its file name unless given.
    pub title: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DetachParams {
    pub project: String,
    pub id: String,
    /// The file's name, as `task.attach` gave it (`asset:` may lead).
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LinkParams {
    pub project: String,
    pub id: String,
    /// An http or https URL.
    pub url: String,
    pub title: Option<String>,
    /// Take the link off instead.
    #[serde(default)]
    pub remove: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Attached {
    /// The file's name: refer to it as `asset:<name>`.
    pub name: String,
    pub task: TaskView,
}

/// Rewrite the task's list field `name` with `change`, retrying when
/// another writer changed it between the read and the write.
fn rewrite(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    id: &str,
    name: &str,
    change: &dyn Fn(Option<&Value>) -> Result<Value, String>,
) -> Result<(), RpcError> {
    for _ in 0..TRIES {
        let (value, rev) = ctx.kernel.read(|conn| {
            board.read(conn, project, |state, _| {
                let task = state
                    .live(id)
                    .ok_or_else(|| RpcError::not_found(format!("no task `{id}`")))?;
                let held = task.fields.get(name);
                Ok((held.map(|f| f.value.clone()), held.map_or(0, |f| f.rev)))
            })
        })?;
        let next = change(value.as_ref()).map_err(RpcError::invalid_params)?;
        let command = Command::Set {
            id: id.to_owned(),
            fields: Fields::from([(name.to_owned(), next)]),
            base: [(name.to_owned(), rev)].into(),
        };
        match applied(board.submit(ctx, project, &cid_or_new(None), &command)?) {
            Ok(_) => return Ok(()),
            Err(e) if e.message.contains("changed since you read it") => {}
            Err(e) => return Err(e),
        }
    }
    Err(RpcError::conflict(format!(
        "the task's `{name}` kept changing; try again"
    )))
}

/// The task `text` names, which the caller may change.
fn target(
    board: &Board,
    ctx: &Ctx<'_>,
    p: &str,
    text: &str,
) -> Result<(Project, String), RpcError> {
    let project = Board::project(ctx, p)?;
    let id = text.to_owned();
    board.check_holds(ctx, &project, &id)?;
    Ok((project, id))
}

fn to_value<T: Serialize>(list: &[T]) -> Result<Value, String> {
    serde_json::to_value(list).map_err(|e| e.to_string())
}

fn attach(board: &Board, ctx: &Ctx<'_>, p: &AttachParams) -> Result<Attached, RpcError> {
    let (project, id) = target(board, ctx, &p.project, &p.id)?;
    let path = std::path::Path::new(&p.file);
    let meta = std::fs::metadata(path)
        .map_err(|e| RpcError::invalid_params(format!("read {}: {e}", p.file)))?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > assets::FILE_BYTES {
        return Err(RpcError::invalid_params(format!(
            "a file is 1 to {} bytes",
            assets::FILE_BYTES
        )));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| RpcError::invalid_params(format!("read {}: {e}", p.file)))?;
    let (mime, ext) = assets::sniff(&bytes);
    let hash = docs::model::hex(&<sha2::Sha256 as sha2::Digest>::digest(&bytes));
    let name = format!("{hash}.{ext}");
    let title = p.title.clone().unwrap_or_else(|| {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let file = Attachment {
        name: name.clone(),
        mime: mime.to_owned(),
        bytes: bytes.len() as u64,
        title,
    };
    // Checked before the bytes are kept, so a refused file leaves nothing.
    let held = ctx.kernel.read(|conn| {
        board.read(conn, &project, |state, _| {
            Ok(state
                .live(&id)
                .and_then(|t| t.value("attachments"))
                .cloned())
        })
    })?;
    assets::attach(&assets::read(held.as_ref()), file.clone()).map_err(RpcError::invalid_params)?;
    let dir = board.homes.attachments(&project.id);
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(dir.join(&name), &bytes))
        .map_err(|e| RpcError::internal(format!("store {name}: {e}")))?;
    rewrite(board, ctx, &project, &id, "attachments", &|v| {
        to_value(&assets::attach(&assets::read(v), file.clone())?)
    })?;
    Ok(Attached {
        name,
        task: board.task(ctx, &project, &id)?,
    })
}

fn detach(board: &Board, ctx: &Ctx<'_>, p: &DetachParams) -> Result<TaskView, RpcError> {
    let (project, id) = target(board, ctx, &p.project, &p.id)?;
    rewrite(board, ctx, &project, &id, "attachments", &|v| {
        to_value(&assets::detach(&assets::read::<Attachment>(v), &p.name)?)
    })?;
    board.task(ctx, &project, &id)
}

fn link(board: &Board, ctx: &Ctx<'_>, p: &LinkParams) -> Result<TaskView, RpcError> {
    let (project, id) = target(board, ctx, &p.project, &p.id)?;
    rewrite(board, ctx, &project, &id, "links", &|v| {
        let list = assets::read::<Link>(v);
        to_value(&if p.remove {
            assets::unlink(&list, &p.url)?
        } else {
            assets::link(&list, &p.url, p.title.as_deref())?
        })
    })?;
    board.task(ctx, &project, &id)
}

/// One line for a task answer.
fn render_task(v: &Value) -> String {
    let count = |f: &str| v["fields"][f].as_array().map_or(0, Vec::len);
    format!(
        "{}  {} files, {} links",
        v["id"].as_str().unwrap_or(""),
        count("attachments"),
        count("links")
    )
}

fn add(table: &mut MethodTable, def: MethodDef) {
    table.add(def.cli_fills(&["project"]));
}

/// Add this lane's methods.
pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    add(
        table,
        method(
            "task.attach",
            "Attach a file to a task; refer to it in Markdown as `asset:<name>`.\n\nThe core keeps \
             the bytes beside the project's log, named by their hash, so the same file twice is \
             kept once. A file is at most 25 MiB; a task holds at most 100 files and 256 MiB.",
            move |ctx, p: AttachParams| attach(&b, ctx, &p),
        )
        .positional(&["id", "file"])
        .paths(&["file"])
        .render(|v| format!("Attached as asset:{}.", v["name"].as_str().unwrap_or(""))),
    );
    let b = board.clone();
    add(
        table,
        method(
            "task.detach",
            "Take a file off a task. Its bytes stay with the core.",
            move |ctx, p: DetachParams| detach(&b, ctx, &p),
        )
        .positional(&["id", "name"])
        .access(Access::Session)
        .render(render_task),
    );
    let b = board.clone();
    add(
        table,
        method(
            "task.link",
            "Link a URL to a task, with a title. The same URL twice keeps one; `--remove` takes \
             it off.",
            move |ctx, p: LinkParams| link(&b, ctx, &p),
        )
        .positional(&["id", "url"])
        .access(Access::Session)
        .render(render_task),
    );
}

#[cfg(test)]
mod tests;
