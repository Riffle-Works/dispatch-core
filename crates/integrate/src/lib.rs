//! `integrate`: keeps a project's board in step with Linear and GitHub
//! Issues, and reads pull requests.
//!
//! The deciding code is pure: the field merge (`merge`), mapping values
//! both ways (`map`) and one sync pass over a board and a tracker behind
//! traits (`engine`). The HTTP clients live behind
//! [`Tracker`](tracker::Tracker), so nothing here needs the network to be
//! tested.

mod archive;
mod comments;
pub mod container_fields;
pub mod containers;
pub mod engine;
pub mod export;
#[cfg(feature = "fake")]
pub mod fake;
pub mod github;
pub mod http;
pub mod initiatives;
pub mod linear;
pub mod links;
pub mod map;
pub mod merge;
pub mod oauth;
mod person;
pub mod place;
pub mod pr;
mod push;
mod reconcile;
pub mod state;
pub mod structure;
pub mod teams;
pub mod tracker;
pub mod watch;
pub mod workspace;
