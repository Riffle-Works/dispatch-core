//! `docs`: docs and their revisions.
//!
//! The model and its checks (`model`), sections derived from headings
//! (`sections`), section edits (`ops`), the three-way merge (`merge`), the
//! rules that decide every change (`rules`, `review`, `links`) and the
//! prompt section a run reads (`prompt`), docs as a tree (`tree`), and
//! comparing and reverting revisions (`history`). Everything here is pure.

mod checks;
pub mod folder;
pub mod history;
mod links;
pub mod merge;
pub mod model;
pub mod ops;
pub mod prompt;
pub mod review;
pub mod rules;
pub mod search;
pub mod sections;
pub mod tree;
mod writes;

pub use model::{Doc, Rel, Scope, Status};
pub use rules::{Ack, Event, Library, NewDoc, NewLink, Op, Outcome, Refusal, apply};
