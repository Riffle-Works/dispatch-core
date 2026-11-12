//! `memory`: what runs learn, kept for the next run.
//!
//! The model and its checks (`model`), the rules that decide every change
//! (`rules`), which entries a run sees first (`rank`, `decay`), the prompt
//! section (`render`) and the memory files agents keep themselves
//! (`files`). Everything here is pure.

pub mod decay;
mod decide;
pub mod files;
pub mod model;
pub mod rank;
pub mod render;
pub mod rules;

pub use model::{Entry, Kind, Scope, Trust};
pub use rules::{Ack, Event, NewEntry, Op, Shelf, apply};
