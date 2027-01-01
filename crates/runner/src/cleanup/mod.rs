//! Cleaning up worktrees: removing ones whose work is done, deleting build
//! output from idle ones, and saying how much disk each uses.
//!
//! `settings` holds `worktrees.*`, `rules` decides, `scan` looks and
//! `apply` acts; `nested` checks repositories inside one; `measure` sizes them for usage. `api` adds
//! `worktrees.usage`, `worktrees.clean` and the settings methods; `sweep`
//! cleans on its own every half hour; `cache` sends runs' Rust compiles
//! through sccache when it is installed.

mod api;
pub mod apply;
pub mod cache;
pub(crate) mod lifecycle;
pub mod measure;
mod nested;
pub mod rules;
pub mod scan;
pub mod settings;
mod sweep;
pub mod targets;

pub(crate) use api::register;
pub use apply::{Cleaned, Item};
pub(crate) use sweep::work as sweep;
pub use targets::Target;
