//! `planning`: what the planning view shows, worked out from a project's
//! board. Progress and dates for each container, each milestone's rubric,
//! who works on what against their capacity, the daily digest, the planning
//! audit, the dependency graph and the timeline.
//!
//! Everything here is pure: it takes a board, the project's statuses and
//! settings and a moment, and returns values. Planning only informs; nothing
//! here refuses a change.

mod across;
pub mod allocation;
pub mod assess;
pub mod audit;
pub mod dates;
pub mod digest;
pub mod graph;
pub mod index;
pub mod initiatives;
pub mod notices;
pub mod order;
pub mod progress;
pub mod rubric;
pub mod settings;
pub mod timeline;
pub mod week;

#[cfg(test)]
mod fixture;

pub use index::{Item, Plan};
pub use settings::Settings;
