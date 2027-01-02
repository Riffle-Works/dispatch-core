//! A run carried to another of its person's computers: `run.export` and
//! `run.import` through a file, `run.move` and `run.bring` between linked
//! machines.
//!
//! What goes: the run's record and log, its commits and its uncommitted
//! files, its task's words, and Claude Code's own conversation. What never
//! goes: a sign-in, a token, the run's environment, or a file git ignores.
//! The agent goes on under whatever account the other computer is signed in
//! to, which may be another one.

mod api;
pub mod file;
mod link;
mod pack;
pub mod place;
pub mod talk;
mod trust;
pub mod unpack;

use std::path::PathBuf;

use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::model::{Run, RunState};
use crate::runtime::Runner;
use crate::store::Entry;

pub(crate) use api::register;

/// The newest kind of parcel this core reads.
pub const FORMAT: u32 = 1;
/// What a parcel's file name ends in.
pub const EXTENSION: &str = "dispatchrun";

/// Somewhere a run has been: its own id, task and project there. Project ids
/// are random, so one is never mistaken for another computer's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub project: String,
    pub task: String,
    pub run: String,
}

/// The run's project, in words another computer can find its own by.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub name: String,
    /// Every id it goes by: here, and at its home when that is elsewhere.
    pub ids: Vec<String>,
    /// Its repo's `origin`, without any password or token.
    pub origin: Option<String>,
    /// Its folder inside the repo, when it is not the whole of it.
    pub subdir: Option<String>,
}

/// The task's words, for a board that does not have it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Words {
    pub title: String,
    pub body: String,
    pub priority: Option<String>,
}

/// What a parcel says of itself, before its bytes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format: u32,
    /// The system it was packed on, as Rust names it (`macos`, `windows`).
    pub os: String,
    pub source: Source,
    pub task: Words,
    /// The run as it was before it was stopped to be packed.
    pub run: Run,
    pub log: Vec<Entry>,
    /// Everywhere it has been, this computer last.
    pub been: Vec<Place>,
    /// Its branch's commit, and that commit with its uncommitted files on top.
    pub head: String,
    pub snap: String,
}

/// Why `run` cannot go to another computer, or `None` when it can.
pub fn refusal(run: &Run, worktree: bool) -> Option<String> {
    let id = &run.id;
    if matches!(run.state, RunState::Landed | RunState::Closed) {
        return Some(format!("{id} is finished: there is nothing to go on with"));
    }
    if run.merging.is_some() {
        return Some(format!("{id} is being merged; try again in a moment"));
    }
    if !worktree {
        return Some(format!("{id}'s worktree is gone"));
    }
    None
}

/// Where parcels are: what was sent is kept in it, so a run whose other end
/// failed can come back.
fn folder(runner: &Runner) -> Result<PathBuf, RpcError> {
    let dir = runner.worktrees.root.with_file_name("parcels");
    std::fs::create_dir_all(&dir)
        .and_then(|()| terminals::platform::make_private(&dir))
        .map_err(|e| RpcError::internal(format!("make {}: {e}", dir.display())))?;
    Ok(dir)
}

/// A parcel's file by its name, which another machine may have sent.
fn held(runner: &Runner, name: &str) -> Result<PathBuf, RpcError> {
    let ok = !name.is_empty()
        && name.len() <= 80
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !ok {
        return Err(RpcError::invalid_params("that is not a parcel's name"));
    }
    Ok(folder(runner)?.join(format!("{name}.{EXTENSION}")))
}

/// How a system is called in a sentence.
pub fn os_words(os: &str) -> &str {
    match os {
        "macos" => "a Mac",
        "windows" => "a Windows PC",
        "linux" => "a Linux machine",
        _ => "another computer",
    }
}
