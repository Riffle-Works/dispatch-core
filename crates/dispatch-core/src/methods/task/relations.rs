//! Relations at admission: a duplicate closes itself, and a project may
//! close a parent when its last sub-issue is done (`autoCloseParent`) and
//! the open sub-issues of a parent that closes (`autoCloseChildren`).

use std::collections::{HashSet, VecDeque};

use home::Command;
use home::model::{Fields, StatusModel};
use home::rules::relations::{children_to_close, parent_to_close};
use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use serde_json::Value;

use super::board::{Board, applied, cid_or_new};
use crate::homes::project_config;
use crate::methods::project::Project;

/// A task marked a duplicate, with no status asked for, moves to the
/// project's canceled status.
pub fn close_duplicate(fields: &mut Fields, model: &StatusModel) {
    if matches!(fields.get("duplicateOf"), Some(Value::String(_))) && !fields.contains_key("status")
    {
        fields.insert("status".into(), Value::from(model.canceled()));
    }
}

/// The most tasks one change may close by cascade.
const MAX_CLOSES: usize = 500;

/// The closes the project's config asks for now that `id` was set: a
/// worklist, each task closed once, at most `MAX_CLOSES`. A session closes
/// only tasks it holds; others are left for their holders.
pub fn after_set(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    model: &StatusModel,
    id: &str,
) -> Result<(), RpcError> {
    let config = project_config(std::path::Path::new(&project.path))?;
    let on = |k: &str| config.get(k).and_then(Value::as_bool).unwrap_or(false);
    let (up, down) = (on("autoCloseParent"), on("autoCloseChildren"));
    if !up && !down {
        return Ok(());
    }
    let holder = board.session(ctx)?.map(|me| me.holder);
    let mut work: VecDeque<String> = VecDeque::from([id.to_owned()]);
    let mut seen: HashSet<String> = HashSet::from([id.to_owned()]);
    while let Some(done) = work.pop_front() {
        let closes = ctx.kernel.read(|conn| {
            board.read(conn, project, |state, _| {
                Ok(closes_for(state, model, &done, up, down, holder.as_deref()))
            })
        })?;
        for (task, status) in closes {
            if seen.len() >= MAX_CLOSES || !seen.insert(task.clone()) {
                continue;
            }
            let command = Command::Set {
                id: task.clone(),
                fields: Fields::from([("status".to_owned(), Value::from(status))]),
                base: std::collections::BTreeMap::default(),
            };
            applied(board.submit(ctx, project, &cid_or_new(None), &command)?)?;
            work.push_back(task);
        }
    }
    Ok(())
}

/// What closing `done` asks to close next, with the status each takes.
fn closes_for(
    state: &home::Board,
    model: &StatusModel,
    done: &str,
    up: bool,
    down: bool,
    holder: Option<&str>,
) -> Vec<(String, String)> {
    let status = state
        .live(done)
        .and_then(|t| t.value("status"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if !model.is_done(&status) {
        return Vec::new();
    }
    let mut closes: Vec<(String, String)> = Vec::new();
    if down {
        closes.extend(
            children_to_close(state, model, done)
                .into_iter()
                .map(|c| (c, status.clone())),
        );
    }
    if up && let Some(parent) = parent_to_close(state, model, done) {
        closes.push((parent, model.completed().to_owned()));
    }
    let held = |id: &str| {
        state
            .claims
            .get(id)
            .is_some_and(|c| Some(c.holder.as_str()) == holder)
    };
    closes.retain(|(id, _)| holder.is_none() || held(id));
    closes
}

/// A session may change a relation only between tasks it holds: setting
/// `relatedTo` or `duplicateOf` also writes the tasks it names (and the
/// ones it no longer names).
pub fn check_session_links(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    fields: &Fields,
    own: &str,
) -> Result<(), RpcError> {
    if board.session(ctx)?.is_none() {
        return Ok(());
    }
    let mut touched: Vec<String> = Vec::new();
    if let Some(Value::String(original)) = fields.get("duplicateOf") {
        touched.push(original.clone());
    }
    if let Some(Value::Array(related)) = fields.get("relatedTo") {
        touched.extend(related.iter().filter_map(Value::as_str).map(str::to_owned));
        let before = ctx.kernel.read(|conn| {
            board.read(conn, project, |state, _| {
                Ok(home::rules::relations::related_of(state, own))
            })
        })?;
        touched.extend(before);
    }
    for id in touched.iter().filter(|id| *id != own) {
        board.check_holds(ctx, project, id)?;
    }
    Ok(())
}
