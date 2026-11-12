//! The runner: dispatching a task starts that agent's own command-line
//! program in a worktree, inside a held terminal, and carries the work
//! through approval, review, verify and merge.
//!
//! Deciding code (`model`, `policy`, `floor`, `prompt`, `review`, the
//! protocol codecs) takes values and returns values; `git`, `worktree`,
//! `merge` and `verify` do the IO.

pub mod agents;
pub mod claude;
pub mod codex;
pub mod config;
pub mod floor;
pub mod git;
pub mod merge;
pub mod model;
pub mod policy;
pub mod prompt;
pub mod protocol;
pub mod review;
pub mod store;
pub mod text;
pub mod verify;
pub mod worktree;
