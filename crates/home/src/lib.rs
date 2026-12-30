//! `home`: the rules of a project whose home is this core.
//!
//! The model and validation (`model`), the rules that decide every change
//! (`rules`), path overlap for claims (`paths`) and what to work on next
//! (`next`). Everything here is pure: it takes values and returns values.
//!
//! Records other than tasks are collections (`collection`): one command,
//! with each kind's rules in its own module (`labels`, `people`, `cycles`,
//! `containers`, `views`, `templates`, `customers`, `releases`). The other
//! modules each lane of the Linear parity plan owns are declared here too,
//! so no lane edits this file.

pub mod assets;
pub mod automations;
pub mod collection;
pub mod comments;
pub mod containers;
pub mod customers;
pub mod cycles;
pub mod labels;
pub mod lead;
pub mod linked;
pub mod mail;
pub mod mentions;
pub mod model;
pub mod next;
pub mod paths;
pub mod people;
pub mod query;
pub mod releases;
pub mod rules;
pub mod search;
pub mod session;
mod shared;
mod status_words;
pub mod templates;
pub mod views;

pub use rules::{
    Ack, Board, Claim, ClaimOverlap, Command, FieldState, HomeAt, HomeEvent, HomeRules, Record,
    Refusal, Syncer, Task,
};
