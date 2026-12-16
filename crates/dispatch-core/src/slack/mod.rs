//! The Slack gateway (O2): messages posted in chosen Slack channels become
//! triage tasks in a project, with the writer's words fenced as from
//! outside, one task per message.
//!
//! Set up with `slack.connect` (a Slack app with Socket Mode and an
//! app-level token, so nothing needs a public address). The core's timer
//! starts the connection when one is set up (`run_due`); it acks every
//! event at once and reconnects on its own.

mod config;
mod intake;
pub mod made;
mod socket;

use std::sync::{Arc, Mutex};

use home::Command;
use kernel::Kernel;
use kernel::methods::{Caller, Ctx, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::homes::status_model;
use crate::methods::task::board::{Board, applied, cid_or_new, random_hex};
use config::Config;
use intake::Posted;

/// Who the gateway writes as.
const ACTOR: &str = "agent:dispatch-slack";

/// The running connection: how to stop it and how it stands.
struct Live {
    stop: tokio::sync::watch::Sender<bool>,
    state: Arc<Mutex<String>>,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);

fn live() -> std::sync::MutexGuard<'static, Option<Live>> {
    LIVE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn stop() {
    if let Some(l) = live().take() {
        let _ = l.stop.send(true);
    }
}

/// Make the task a post becomes, unless one was made for it already;
/// the new task's id.
pub fn take(
    kernel: &Kernel,
    board: &Board,
    config: &Config,
    posted: &Posted,
) -> Result<Option<String>, RpcError> {
    if !intake::takes(&config.channels, posted) {
        return Ok(None);
    }
    let ctx = Ctx {
        caller: Caller::new(Transport::InProcess),
        kernel,
        stream: None,
    };
    let project = Board::project(&ctx, &config.project)?;
    let model = status_model(std::path::Path::new(&project.path))?;
    let origin = intake::origin(posted);
    let made = board.read_replica(&project, |log| {
        Ok(log.state().tasks.values().any(|t| {
            !t.removed && t.value("derivedFrom").and_then(Value::as_str) == Some(origin.as_str())
        }))
    })?;
    if made {
        return Ok(None);
    }
    let fields = intake::task_fields(posted, &model, &kernel::random_hex(8));
    let id = format!("t-{}", random_hex());
    let command = Command::Create {
        id: id.clone(),
        fields,
    };
    // Recorded first, so the task's own event never arrives unrecorded.
    kernel.write(|w| made::record(w.conn(), &project.id, &id, &posted.channel))?;
    let submitted = board
        .submit_as(&ctx, &project, &cid_or_new(None), ACTOR, &command)
        .and_then(applied);
    let (renamed, _) = match submitted {
        Ok(done) => done,
        Err(err) => {
            kernel.write(|w| made::forget(w.conn(), &id))?;
            return Err(err);
        }
    };
    let task = renamed.unwrap_or_else(|| id.clone());
    if task != id {
        kernel.write(|w| {
            made::forget(w.conn(), &id)?;
            made::record(w.conn(), &project.id, &task, &posted.channel)
        })?;
    }
    Ok(Some(task))
}

/// Start the connection when one is set up and none runs. Called on the
/// core's timer, inside its runtime.
pub fn run_due(kernel: &Arc<Kernel>, board: &Board) {
    let Ok(Some(config)) = config::read(&board.links.secrets()) else {
        return;
    };
    let mut slot = live();
    if slot.is_some() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let (tx, rx) = std::sync::mpsc::channel::<Posted>();
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let state = Arc::new(Mutex::new("connecting".to_owned()));
    let s = state.clone();
    let up = move |line: String| {
        crate::server::log(&format!("slack: {line}"));
        *s.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = line;
    };
    handle.spawn(socket::run(config.app_token.clone(), tx, stop_rx, up));
    let (k, b) = (kernel.clone(), board.clone());
    std::thread::spawn(move || {
        for posted in rx {
            if let Err(e) = take(&k, &b, &config, &posted) {
                crate::server::log(&format!("slack: a post was not taken: {}", e.message));
            }
        }
    });
    *slot = Some(Live {
        stop: stop_tx,
        state,
    });
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ConnectParams {
    project: String,
    /// The Slack app's app-level token (`xapp-…`), with `connections:write`.
    app_token: String,
    /// The channel ids (`C…`) whose messages become triage tasks.
    channels: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Status {
    connected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    channels: Vec<String>,
    /// How the connection stands, as it last said.
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<String>,
}

fn status(board: &Board) -> Result<Status, RpcError> {
    let config = config::read(&board.links.secrets())?;
    let state = live().as_ref().map(|l| {
        l.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    });
    Ok(Status {
        connected: config.is_some(),
        project: config.as_ref().map(|c| c.project.clone()),
        channels: config.map(|c| c.channels).unwrap_or_default(),
        state,
    })
}

/// Refuse a caller who may not manage the project the gateway now feeds.
fn check_current(board: &Board, ctx: &Ctx<'_>) -> Result<(), RpcError> {
    if let Some(current) = config::read(&board.links.secrets())? {
        let project = Board::project(ctx, &current.project)?;
        crate::methods::caller::check_manage(ctx, &project)?;
    }
    Ok(())
}

fn connect(board: &Board, ctx: &Ctx<'_>, p: ConnectParams) -> Result<Status, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    crate::methods::caller::check_manage(ctx, &project)?;
    check_current(board, ctx)?;
    if !p.app_token.starts_with("xapp-") {
        return Err(RpcError::invalid_params(
            "Socket Mode needs the app-level token, which starts `xapp-`",
        ));
    }
    let channel = |c: &String| {
        !c.is_empty() && c.len() <= 32 && c.chars().all(|ch| ch.is_ascii_alphanumeric())
    };
    if p.channels.is_empty() || !p.channels.iter().all(channel) {
        return Err(RpcError::invalid_params(
            "name the channels by their Slack ids (`C…`)",
        ));
    }
    let config = Config {
        app_token: p.app_token,
        project: project.id,
        channels: p.channels,
    };
    config::write(&board.links.secrets(), &config)?;
    // The timer starts it again with these settings.
    stop();
    status(board)
}

/// Add this module's methods.
pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(made::MIGRATIONS);
    let b = board.clone();
    table.add(
        method(
            "slack.connect",
            "Turn messages in Slack channels into triage tasks in a project.\n\nUse a Slack app \
             with Socket Mode on, subscribed to message events, and its app-level token. The \
             writer's words are fenced as from outside. The token is kept in a private file.",
            move |ctx, p: ConnectParams| connect(&b, ctx, p),
        )
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(method(
        "slack.status",
        "Whether the Slack gateway is set up, and how its connection stands.",
        move |_, _: NoParams| status(&b),
    ));
    let b = board.clone();
    table.add(method(
        "slack.disconnect",
        "Stop the Slack gateway and forget its token.",
        move |ctx, _: NoParams| {
            check_current(&b, ctx)?;
            stop();
            config::remove(&b.links.secrets())?;
            status(&b)
        },
    ));
}

#[cfg(test)]
mod tests;
