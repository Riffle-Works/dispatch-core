//! `integrate`: keeps a project's board in step with Linear and GitHub
//! Issues, and reads pull requests.
//!
//! The deciding code is pure: the field merge (`merge`), mapping values
//! both ways (`map`) and one sync pass over a board and a tracker behind
//! traits (`engine`). The HTTP clients live behind
//! [`Tracker`](tracker::Tracker), so nothing here needs the network to be
//! tested.

mod comments;
pub mod engine;
#[cfg(feature = "fake")]
pub mod fake;
pub mod github;
pub mod http;
pub mod linear;
pub mod map;
pub mod merge;
pub mod pr;
mod reconcile;
pub mod state;
pub mod tracker;
