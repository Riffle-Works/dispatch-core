//! The Slack gateway (O2): messages posted in chosen Slack channels become
//! triage tasks in a project, with the writer's words fenced as from
//! outside, one task per message. When the fix for one merges, its thread
//! hears so, in one line, once.
//!
//! Set up with `slack.connect` (a Slack app with Socket Mode, its app-level
//! token to listen and its bot token to reply). This core opens the
//! connection itself, so nothing needs a public address and no server in
//! between sees a message. The core's timer starts the connection when one
//! is set up (`run_due`); it acks every event at once, reconnects on its
//! own, and reads what it missed while away.
//!
//! A message never starts an agent: its task waits in triage for a person,
//! unless they made an automation for Slack messages.

mod config;
mod filing;
mod intake;
pub mod made;
mod markup;
mod merged;
mod methods;
mod reply;
mod rest;
mod socket;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use home::Command;
use integrate::http::Network;
use kernel::Kernel;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::RpcError;
use serde_json::Value;

use crate::homes::status_model;
use crate::methods::sync::GithubForge;
use crate::methods::task::board::{Board, applied, cid_or_new, random_hex};
use config::Config;
use filing::{Desk, Heard};
use intake::{Place, Posted};
pub use methods::register;
use rest::Rest;

/// Who the gateway writes as.
const ACTOR: &str = "agent:dispatch-slack";

/// The running connection: how to stop it and how it stands.
struct Live {
    stop: tokio::sync::watch::Sender<bool>,
    state: Arc<Mutex<String>>,
    /// What went wrong with filing, until it is mended.
    problem: Arc<Mutex<Option<String>>>,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn live() -> std::sync::MutexGuard<'static, Option<Live>> {
    locked(&LIVE)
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
    if !intake::takes(&config.channels, posted) || kernel.read(|conn| made::taken(conn, posted))? {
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
    let place = Place {
        channel: config.name(&posted.channel),
        workspace: config.workspace.as_ref().map(|w| w.url.as_str()),
    };
    let fields = intake::task_fields(posted, place, &model, &kernel::random_hex(8))
        .map_err(RpcError::invalid_params)?;
    let id = format!("t-{}", random_hex());
    let command = Command::Create {
        id: id.clone(),
        fields,
    };
    // Recorded first, so the task's own event never arrives unrecorded.
    kernel.write(|w| made::record(w.conn(), &project.id, &id, posted))?;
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
            made::record(w.conn(), &project.id, &task, posted)
        })?;
    }
    Ok(Some(task))
}

/// The longest one call to Slack takes: these run on the core's timer.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Slack's Web API with the bot token, when there is one.
fn web(config: &Config) -> Option<Rest<Network>> {
    config.bot_token.as_ref().map(|token| Rest {
        http: Network::with_timeout(TIMEOUT),
        base: rest::api_base(),
        token: token.clone(),
    })
}

/// Start the connection when one is set up and none runs, and tell the
/// threads whose fix merged. Called on the core's timer, inside its runtime.
pub fn run_due(kernel: &Arc<Kernel>, board: &Board) {
    let Ok(Some(config)) = config::read(&board.links.secrets()) else {
        return;
    };
    connect_due(kernel, board, &config);
    let now = kernel::now_ms();
    let looked = reply::look(
        kernel,
        board,
        &GithubForge,
        &config,
        web(&config).as_ref(),
        now,
    );
    if let Err(e) = looked {
        crate::server::log(&format!("slack: replies: {}", e.message));
    }
}

fn connect_due(kernel: &Arc<Kernel>, board: &Board, config: &Config) {
    let mut slot = live();
    if slot.is_some() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let (tx, rx) = std::sync::mpsc::channel::<Heard>();
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let state = Arc::new(Mutex::new("connecting".to_owned()));
    let problem = Arc::new(Mutex::new(None));
    let said = state.clone();
    let up = move |line: String| {
        crate::server::log(&format!("slack: {line}"));
        *locked(&said) = line;
    };
    handle.spawn(socket::run(config.app_token.clone(), tx, stop_rx, up));
    let (kernel, board, config) = (kernel.clone(), board.clone(), config.clone());
    let filing = problem.clone();
    std::thread::spawn(move || {
        let wrong = |what: Option<String>| {
            if let Some(line) = &what {
                crate::server::log(&format!("slack: {line}"));
            }
            *locked(&filing) = what;
        };
        Desk::new(&kernel, &board, &config, web(&config), &wrong).run(&rx);
    });
    *slot = Some(Live {
        stop: stop_tx,
        state,
        problem,
    });
}

#[cfg(test)]
mod tests;
