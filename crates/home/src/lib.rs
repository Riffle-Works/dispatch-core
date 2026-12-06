//! `home`: the rules of a project whose home is this core.
//!
//! The model and validation (`model`), the rules that decide every change
//! (`rules`), path overlap for claims (`paths`) and what to work on next
//! (`next`). Everything here is pure: it takes values and returns values.

pub mod lead;
pub mod mail;
pub mod model;
pub mod next;
pub mod paths;
pub mod rules;
pub mod session;
mod shared;
mod status_words;

pub use rules::{
    Ack, Board, Claim, ClaimOverlap, Command, FieldState, HomeAt, HomeEvent, HomeRules, Record,
    Refusal, Syncer, Task,
};
