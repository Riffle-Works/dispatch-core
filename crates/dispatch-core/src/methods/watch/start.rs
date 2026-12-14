//! `watch.start`: who asks decides how a watch is allowed. The person
//! starts one at once; the Overseer asks them through its approval gate,
//! which shows the whole command; a run asks as its own Bash would. A watch
//! with no command (one that follows a run) runs nothing, so needs no one.

use kernel::Kernel;
use kernel::methods::{Ctx, Tier};
use kernel::rpc::{ErrorKind, RpcError};
use serde_json::json;

use super::rules::{self, Given};
use super::store::{self, New};
use super::{Spec, StartParams, Started};
use crate::methods::overseer::act::ActParams;
use crate::methods::overseer::{act_api, names, role, words::one_line};
use crate::methods::project;
use crate::methods::task::board::Board;

/// Who is calling.
#[derive(Debug, Clone)]
pub enum Who {
    /// The person: the CLI or the app.
    Person,
    /// The Overseer, in this conversation.
    Overseer(String),
    /// A run's agent, in this run.
    Run(String),
}

impl Who {
    /// Whether this caller may see and stop a watch: a run, only its own.
    pub fn may_see(&self, spec: &Spec) -> bool {
        match self {
            Who::Run(run) => spec.target == *run,
            _ => true,
        }
    }
}

/// Who calls, or a refusal for anyone else.
pub fn who(ctx: &Ctx<'_>) -> Result<Who, RpcError> {
    let Some(n) = ctx.caller.session_row() else {
        return match ctx.caller.tier {
            Tier::Operator => Ok(Who::Person),
            _ => Err(RpcError::new(
                ErrorKind::Forbidden,
                "only the person, the Overseer or a run's agent uses watches",
            )),
        };
    };
    if let Some(c) = ctx.kernel.read(|c| role::conversation_of_row(c, n))? {
        return Ok(Who::Overseer(c.id));
    }
    let run = ctx.kernel.read(|c| {
        let Some(session) = role::session_id(c, n)? else {
            return Ok(None);
        };
        runner::store::run_of_session(c, &session)
    })?;
    match run {
        Some((run, _)) => Ok(Who::Run(run)),
        None => Err(RpcError::new(
            ErrorKind::Forbidden,
            "only the person, the Overseer or a run's agent uses watches",
        )),
    }
}

/// What a watch watches, in a few words and by name.
fn describe(kernel: &Kernel, board: &Board, spec: &Spec) -> String {
    if let Some(on) = &spec.on {
        let task = kernel
            .read(|c| runner::store::find(c, &on.run))
            .map_or_else(
                |_| "a run".to_owned(),
                |r| names::task_name(kernel, board, &r.project, &r.task),
            );
        return format!("{task} reaching {}", on.states.join(" or "));
    }
    let command = one_line(spec.command.as_deref().unwrap_or(""), 60);
    format!(
        "`{command}` every {}s {}",
        spec.every_secs,
        spec.until.words()
    )
}

/// The run a watch reports to or follows, checked to be live.
fn live_run(kernel: &Kernel, id: &str) -> Result<runner::model::Run, RpcError> {
    let run = kernel.read(|c| runner::store::find(c, id))?;
    if run.state.is_over() {
        return Err(RpcError::conflict(
            "that run has ended; a watch cannot report to it",
        ));
    }
    Ok(run)
}

/// The watch the params describe, with its target and folder settled.
fn spec_of(ctx: &Ctx<'_>, who: &Who, p: &StartParams) -> Result<Spec, RpcError> {
    let checked = rules::check(&Given {
        title: &p.title,
        command: p.command.as_deref(),
        on_run: p.on.is_some(),
        every_secs: p.every_secs,
        until: p.until.as_deref(),
        expires_in_mins: p.expires_in_mins,
    })
    .map_err(RpcError::invalid_params)?;
    if let Some(on) = &p.on {
        ctx.kernel.read(|c| runner::store::find(c, &on.run))?;
        if on.states.is_empty() {
            return Err(RpcError::invalid_params("`on.states` names at least one"));
        }
    }
    let target = match (who, p.target.as_deref()) {
        (Who::Run(own), None) => own.clone(),
        (Who::Run(own), Some(t)) if t == own => own.clone(),
        (Who::Run(_), Some(_)) => {
            return Err(RpcError::invalid_params(
                "a run's watches report to that run; leave `for` out",
            ));
        }
        (_, None | Some("overseer")) => "overseer".to_owned(),
        (_, Some(run)) => run.to_owned(),
    };
    let (project, cwd) = if target == "overseer" {
        let p = match &p.project {
            Some(name) => ctx.kernel.read(|c| project::resolve(c, name))?,
            None => only_project(ctx)?,
        };
        (p.id, p.path)
    } else {
        let run = live_run(ctx.kernel, &target)?;
        (run.project, run.worktree.path)
    };
    Ok(Spec {
        id: format!("w-{}", kernel::random_hex(4)),
        title: p.title.trim().to_owned(),
        command: p.command.clone(),
        on: p.on.clone(),
        every_secs: checked.every_secs,
        until: checked.until,
        expires_in_mins: checked.expires_in_mins,
        target,
        project: Some(project),
        cwd: Some(cwd),
    })
}

fn only_project(ctx: &Ctx<'_>) -> Result<project::Project, RpcError> {
    let mut all = ctx.kernel.read(project::all)?;
    if all.len() == 1 {
        return Ok(all.remove(0));
    }
    Err(RpcError::invalid_params(
        "name the `project` whose folder the command runs in",
    ))
}

pub fn start(board: &Board, ctx: &Ctx<'_>, p: &StartParams) -> Result<Started, RpcError> {
    let who = who(ctx)?;
    let spec = spec_of(ctx, &who, p)?;
    let what = describe(ctx.kernel, board, &spec);
    let conversation = match &who {
        Who::Overseer(c) => Some(c.as_str()),
        _ => None,
    };
    let at_once = match (&who, &spec.command) {
        (Who::Person, _) => Some("person"),
        (_, None) => Some("no-shell"),
        _ => None,
    };
    ctx.kernel.write(|w| {
        store::insert(
            w,
            &New {
                spec: &spec,
                what: &what,
                state: "asking",
                approved: None,
                conversation,
            },
        )?;
        match at_once {
            Some(by) => store::activate(w, &spec.id, by).map(|_| ()),
            None => store::changed(w, &spec.id).map(|_| ()),
        }
    })?;
    if at_once.is_none() {
        match &who {
            Who::Overseer(_) => ask_the_person(board, ctx, &spec)?,
            Who::Run(_) => ask_as_bash(ctx, &spec)?,
            Who::Person => {}
        }
    }
    let watch = ctx.kernel.read(|c| store::find(c, &spec.id))?.view();
    Ok(Started {
        queued: watch.state == "asking",
        watch,
    })
}

/// The Overseer's watch goes through its approval gate, as an action.
fn ask_the_person(board: &Board, ctx: &Ctx<'_>, spec: &Spec) -> Result<(), RpcError> {
    let action = act_api::ask_to_act(
        board,
        ctx,
        &ActParams {
            watch: Some(spec.clone()),
            ..ActParams::of("watch", spec.project.as_deref().unwrap_or_default())
        },
    )?;
    ctx.kernel.write(|w| {
        store::set_action(w.conn(), &spec.id, &action.id)?;
        if action.state == "failed" || action.state == "denied" {
            store::end(w, &spec.id, "not approved")?;
        }
        Ok(())
    })
}

/// A run's watch is decided as its Bash call would be, by the run's mode.
fn ask_as_bash(ctx: &Ctx<'_>, spec: &Spec) -> Result<(), RpcError> {
    let command = spec.command.clone().unwrap_or_default();
    let decided = ctx.kernel.call(
        ctx.caller,
        "run.decide",
        json!({ "tool": "Bash", "stage": "approval", "input": {
            "command": command,
            "description": format!("A watch, \"{}\": runs every {}s in this run's worktree",
                one_line(&spec.title, 80), spec.every_secs),
        } }),
    )?;
    ctx.kernel.write(|w| {
        match decided["decision"].as_str() {
            Some("allow") => {
                store::activate(w, &spec.id, "run-policy")?;
            }
            Some("wait") => {
                let gate = decided["gate"].as_str().unwrap_or_default();
                store::set_gate(w.conn(), &spec.id, gate)?;
            }
            _ => {
                let why = decided["reason"].as_str().unwrap_or("denied");
                store::end(w, &spec.id, &format!("not allowed: {}", one_line(why, 200)))?;
            }
        }
        Ok(())
    })
}

/// The Overseer's watch, once its person approved it: on from now.
pub fn approved(kernel: &Kernel, board: &Board, spec: &Spec) -> Result<String, RpcError> {
    // The folder is settled again here, so an action carrying another
    // starts nothing its person did not see.
    let cwd = if spec.target == "overseer" {
        let p = kernel.read(|c| project::resolve(c, spec.project.as_deref().unwrap_or("")))?;
        p.path
    } else {
        live_run(kernel, &spec.target)?.worktree.path
    };
    if spec.cwd.as_deref() != Some(cwd.as_str()) {
        return Err(RpcError::invalid_params(format!(
            "a watch for this runs in {cwd}, not where the action says"
        )));
    }
    let what = describe(kernel, board, spec);
    kernel.write(|w| {
        store::insert(
            w,
            &New {
                spec,
                what: &what,
                state: "asking",
                approved: None,
                conversation: None,
            },
        )?;
        store::activate(w, &spec.id, "gate")
    })?;
    Ok(format!("the watch \"{}\" is on", one_line(&spec.title, 80)))
}
