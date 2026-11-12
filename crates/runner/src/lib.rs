//! The runner: dispatching a task starts that agent's own command-line
//! program in a worktree, inside a held terminal, and carries the work
//! through approval, review, verify and merge.

pub mod git;
pub mod prompt;
pub mod text;
pub mod worktree;
