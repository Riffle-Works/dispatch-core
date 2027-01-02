//! The runner: dispatching a task starts that agent's own command-line
//! program in a worktree, inside a held terminal, and carries the work
//! through approval and the project's checks to a pull request, which
//! GitHub merges.
//!
//! Deciding code (`model`, `policy`, `floor`, `prompt`, `review`, the
//! protocol codecs) takes values and returns values. The rest does the IO:
//! git, terminals, the database.

pub mod agents;
mod api;
mod aside;
pub mod asked;
pub mod brief;
mod browse;
pub mod browser;
pub mod browser_steps;
mod checked;
pub mod claude;
pub mod claude_memory;
pub mod clean_env;
pub mod cleanup;
pub mod codex;
pub mod completion;
pub mod config;
pub mod connectors;
mod decide;
pub mod diff;
pub mod diff_git;
pub mod elsewhere;
mod findings_api;
pub mod floor;
mod follow;
pub mod forge;
pub mod git;
pub mod held;
mod host_api;
pub mod jobs;
mod land_api;
mod landing;
pub mod left;
pub mod leftover;
pub mod leftovers;
pub mod limit;
mod line;
pub mod linked;
mod local;
pub mod mailed;
pub mod merge;
pub mod milestone;
pub mod milestone_dispatch;
mod milestone_dispatch_api;
pub mod model;
pub mod news;
pub mod outcome;
mod outcome_api;
pub mod over;
pub mod own;
pub mod pace;
pub mod parcel;
pub mod person;
mod pipeline;
pub mod plan;
mod plan_api;
pub mod policy;
pub mod pressure;
pub mod preview;
mod preview_serve;
pub mod prompt;
pub mod protocol;
pub mod pull;
pub mod real;
pub mod recover;
pub mod reported;
pub mod rest;
pub mod retry;
pub mod review;
pub mod review_config;
pub mod review_context;
mod review_gather;
pub mod review_prompt;
mod room;
mod runtime;
pub mod scope;
pub mod scratch;
pub mod security;
mod security_pass;
pub mod shot_file;
pub mod slots;
pub mod stall;
pub mod start;
pub mod start_on;
pub mod store;
pub mod text;
mod turn_end;
pub mod upstream;
pub mod verify;
pub mod verify_clock;
mod verify_process;
mod watch;
pub mod worktree;

use std::sync::Arc;

use kernel::methods::MethodTable;

pub use api::stop as stop_run;
pub use runtime::{RemoteLog, Runner, operator};

/// Add the run methods, events, snapshot part and migrations, and follow
/// the terminals runs are hosted in.
pub fn register(table: &mut MethodTable, runner: &Arc<Runner>) {
    api::register(table, runner);
    host_api::register(table, runner);
    plan_api::register(table, runner);
    milestone_dispatch_api::register(table, runner);
    cleanup::register(table, runner);
    connectors::register(table, runner);
    retry::register(table, runner);
    parcel::register(table, runner);
    runner.terminals.observe(runner.clone());
}
