//! Carrying an action out, as the operator in process (its person approved
//! it, granted its kind, or asked for it): through the project's line as
//! `agent:overseer`, a team-wide one wrapped in `AsLead`.

use std::collections::BTreeMap;
use std::path::Path;

use home::Command;
use home::model::Fields;
use kernel::Kernel;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::RpcError;
use serde_json::{Value, json};

use super::act::{ActParams, Outcome, Part, canonical, team_wide};
use super::edit::{self, TaskEdit};
use super::make::NewTask;
use super::make_run;
use super::speak::{self, Taken};
use crate::homes::status_model;
use crate::methods::machine::machine_id;
use crate::methods::task::board::{Board, applied, cid_or_new, random_hex};

/// Who the line records an action as.
const ACTOR: &str = "agent:overseer";

fn fields(pairs: &[(&str, Value)]) -> Fields {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

/// Carries actions out as the operator, in process: the person approved
/// it, or granted its kind.
struct Doer<'a> {
    board: &'a Board,
    ctx: Ctx<'a>,
    project: crate::methods::project::Project,
    me: String,
    team_wide: bool,
}

impl Doer<'_> {
    /// Submit a command; the fields a `Set` left as they were because
    /// someone changed them since its base.
    fn submit(&self, command: Command) -> Result<Vec<String>, RpcError> {
        let command = if self.team_wide {
            Command::AsLead {
                core: self.me.clone(),
                command: Box::new(command),
            }
        } else {
            command
        };
        let ack =
            self.board
                .submit_as(&self.ctx, &self.project, &cid_or_new(None), ACTOR, &command)?;
        applied(ack).map(|(_, stale)| stale.into_keys().collect())
    }

    fn set(&self, task: &str, pairs: &[(&str, Value)]) -> Result<(), RpcError> {
        self.submit(Command::Set {
            id: task.to_owned(),
            fields: fields(pairs),
            base: BTreeMap::new(),
        })
        .map(|_| ())
    }

    fn has_lead(&self) -> Result<bool, RpcError> {
        self.ctx.kernel.read(|conn| {
            self.board
                .read(conn, &self.project, |state, _| Ok(state.lead.is_some()))
        })
    }

    /// Change a task's fields, refusing the whole edit when any of them
    /// changed since the revs the Overseer read.
    fn edit(&self, task: &str, e: &TaskEdit) -> Result<Outcome, RpcError> {
        let model = status_model(Path::new(&self.project.path))?;
        let given: Fields = e
            .fields()
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        home::model::validate(&given, &model)
            .map_err(|err| RpcError::invalid_params(err.to_string()))?;
        let now = self.board.task(&self.ctx, &self.project, task)?;
        let stale = edit::stale(e, &now.revs);
        if !stale.is_empty() {
            return Err(RpcError::conflict(format!(
                "{task} changed since the Overseer read it ({}); nothing was changed",
                stale.join(", ")
            ))
            .hint("Read the task again and ask anew."));
        }
        let names: Vec<String> = given.keys().cloned().collect();
        let left = self.submit(Command::Set {
            id: task.to_owned(),
            fields: given,
            base: e.base.clone(),
        })?;
        if !left.is_empty() {
            return Err(RpcError::conflict(format!(
                "{task} changed while this was applied: {} kept what someone else set; the \
                 rest was changed",
                left.join(", ")
            )));
        }
        Ok(Outcome::said(format!(
            "{task} is edited: {}",
            names.join(", ")
        )))
    }

    fn holder(&self, task: &str) -> Result<Option<String>, RpcError> {
        self.ctx.kernel.read(|conn| {
            self.board.read(conn, &self.project, |state, _| {
                if state.live(task).is_none() {
                    return Err(RpcError::not_found(format!("no task `{task}`")));
                }
                Ok(state.claims.get(task).map(|c| c.holder.clone()))
            })
        })
    }

    fn requeue(&self, task: &str) -> Result<Outcome, RpcError> {
        let model = status_model(Path::new(&self.project.path))?;
        if let Some(holder) = self.holder(task)? {
            self.submit(Command::Release {
                task: task.to_owned(),
                holder,
            })?;
        }
        self.set(task, &[("status", Value::from(model.roles.ready.clone()))])?;
        Ok(Outcome::said(format!(
            "{task} is ready again, with no claim"
        )))
    }

    /// Create a task, ready to work, as the Overseer.
    fn create(&self, t: &NewTask) -> Result<Outcome, RpcError> {
        let model = status_model(Path::new(&self.project.path))?;
        let mut given = Fields::new();
        given.insert("title".into(), Value::from(t.title.trim()));
        given.insert("status".into(), Value::from(model.roles.ready.clone()));
        let optional = [
            ("body", t.body.as_ref().map(|b| json!(b))),
            ("priority", t.priority.as_ref().map(|p| json!(p))),
            ("labels", t.labels.as_ref().map(|l| json!(l))),
            ("parent", t.parent.as_ref().map(|p| json!(p))),
            ("writes", t.writes.as_ref().map(|w| json!(w))),
            ("blockedBy", t.blocked_by.as_ref().map(|b| json!(b))),
        ];
        for (k, v) in optional {
            if let Some(v) = v {
                given.insert(k.into(), v);
            }
        }
        // A parent or blocker named by its key (`APP-4`) is its task's id.
        self.board
            .resolve_links(&self.ctx, &self.project, &mut given)?;
        home::model::validate(&given, &model)
            .map_err(|e| RpcError::invalid_params(e.to_string()))?;
        let mut f = home::model::defaults(&model);
        f.extend(given);
        let id = format!("t-{}", random_hex());
        self.submit(Command::Create {
            id: id.clone(),
            fields: f,
        })?;
        Ok(Outcome {
            text: format!("created {id}"),
            tasks: vec![id],
            runs: Vec::new(),
        })
    }

    fn split(&self, task: &str, parts: &[Part]) -> Result<Outcome, RpcError> {
        let model = status_model(Path::new(&self.project.path))?;
        let parent = self
            .board
            .task(&self.ctx, &self.project, task)?
            .fields
            .get("parent")
            .cloned();
        let mut made = Vec::new();
        for part in parts {
            let mut f = home::model::defaults(&model);
            f.insert("title".into(), Value::from(part.title.clone()));
            f.insert("status".into(), Value::from(model.roles.ready.clone()));
            if let Some(body) = &part.body {
                f.insert("body".into(), Value::from(body.clone()));
            }
            if let Some(writes) = &part.writes {
                f.insert("writes".into(), json!(writes));
            }
            if let Some(parent) = parent.clone().filter(|p| !p.is_null()) {
                f.insert("parent".into(), parent);
            }
            let id = format!("t-{}", random_hex());
            self.submit(Command::Create {
                id: id.clone(),
                fields: f,
            })?;
            made.push(id);
        }
        self.submit(Command::Append {
            id: task.to_owned(),
            kind: "comment".into(),
            entry: Value::from(format!("Split into {}.", made.join(", "))),
        })?;
        self.set(
            task,
            &[("status", Value::from(model.roles.dropped.clone()))],
        )?;
        Ok(Outcome {
            text: format!("{task} is split into {}", made.join(", ")),
            tasks: made,
            runs: Vec::new(),
        })
    }
}

/// Clean the worktrees the action names.
fn clean_worktrees(kernel: &Kernel, p: &ActParams) -> Result<Outcome, RpcError> {
    let done = kernel.call(
        Caller::new(Transport::InProcess),
        "worktrees.clean",
        json!({ "only": p.paths }),
    )?;
    let gone = done["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["action"] != "keep" && i["error"].is_null())
        .count();
    let freed = done["freedBytes"].as_u64().unwrap_or(0) / (1024 * 1024);
    Ok(Outcome::said(format!(
        "cleaned {gone} worktrees, freeing {freed} MiB"
    )))
}

/// Start the watch its person approved.
fn start_watch(kernel: &Kernel, p: &ActParams, action: &str) -> Result<Outcome, RpcError> {
    let spec = p
        .watch
        .as_ref()
        .ok_or_else(|| RpcError::invalid_params("`watch` needs `watch`"))?;
    crate::methods::watch::approved(kernel, spec, action).map(Outcome::said)
}

/// Carry an action out. Answers what came of it.
pub fn carry_out(
    board: &Board,
    kernel: &Kernel,
    p: &ActParams,
    taken: &Taken<'_>,
) -> Result<Outcome, RpcError> {
    let ctx = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel,
        stream: None,
    };
    match canonical(&p.kind) {
        "dispatch" => {
            let run = make_run::start_run_on(
                kernel,
                &p.project,
                &p.task,
                (p.agent.as_deref(), p.model.as_deref(), p.context.as_deref()),
                runner::model::ContextFrom::Overseer,
                p.on.as_deref(),
            )?;
            return Ok(Outcome {
                text: format!("started a run on {}", p.task),
                tasks: Vec::new(),
                runs: vec![run],
            });
        }
        "create-plan" => return make_run::create_plan(kernel, p),
        super::milestone_act::KIND => return super::milestone_act::carry_out(kernel, p),
        "message-run" | "send-as-person" => {
            return speak::carry_out(kernel, &board.sessions.reader.operator, p, taken);
        }
        "clean-worktrees" => return clean_worktrees(kernel, p),
        super::add_api::KIND => return super::add_api::carry_out(kernel, p),
        k if super::policy_act::covers(k) => return super::policy_act::carry_out(kernel, p),
        super::move_act::KIND => return super::move_act::carry_out(kernel, p),
        "watch" => return start_watch(kernel, p, taken.action),
        "send-back" => {
            let id = p.run.clone().unwrap_or_default();
            let run = kernel.read(|c| runner::store::find(c, &id))?;
            if run.project != p.project {
                return Err(RpcError::not_found(format!(
                    "run {id} is not in project {}",
                    p.project
                )));
            }
            kernel.call(
                Caller::new(Transport::InProcess),
                "run.sendBack",
                serde_json::json!({ "run": id, "why": p.why,
                                    "security": p.security == Some(true) }),
            )?;
            return Ok(Outcome {
                text: format!("run {id} is sent back to its agent"),
                tasks: Vec::new(),
                runs: vec![id],
            });
        }
        _ => {}
    }
    let mut doer = Doer {
        board,
        project: Board::project(&ctx, &p.project)?,
        me: kernel.read(machine_id)?,
        team_wide: team_wide(&p.kind),
        ctx,
    };
    let edit = p.edit.as_ref();
    if let Some(e) = edit.filter(|_| p.kind == "edit-task") {
        doer.team_wide = edit::team_wide(e, doer.has_lead()?);
    }
    match p.kind.as_str() {
        "edit-task" => doer.edit(
            &p.task,
            edit.ok_or_else(|| RpcError::invalid_params("`edit-task` needs `edit`"))?,
        ),
        "create-task" => {
            let t = p
                .new_task
                .as_ref()
                .ok_or_else(|| RpcError::invalid_params("`create-task` needs `newTask`"))?;
            let mut out = doer.create(t)?;
            let id = out.tasks[0].clone();
            make_run::then_dispatch(kernel, p, &id, &mut out);
            Ok(out)
        }
        "requeue" => doer.requeue(&p.task),
        "reassign" => {
            let to = p.assignee.clone().unwrap_or_default();
            doer.set(&p.task, &[("assignee", Value::from(to.clone()))])?;
            Ok(Outcome::said(format!("{} is assigned to {to}", p.task)))
        }
        "split" => doer.split(&p.task, p.parts.as_deref().unwrap_or_default()),
        other => Err(RpcError::invalid_params(format!("no action `{other}`"))),
    }
}
