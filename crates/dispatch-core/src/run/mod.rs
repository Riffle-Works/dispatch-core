//! What runs inside a run's terminal: the host that drives the agent, the
//! hooks Claude Code calls, and the connection they share.

mod drive;
pub mod hook;
pub mod host;
pub mod link;
pub mod overseer_hook;
mod summarize;
