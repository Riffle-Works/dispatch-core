//! What a new Overseer conversation is told its person asked it to
//! remember.

use std::collections::HashMap;

use kernel::rpc::RpcError;
use memory::Trust;
use memory::rank::{Context, rank};
use memory::render::INDEX_TOKENS;
use rusqlite::Connection;

use super::shelf;

/// The person's personal entries kept for every project, and those for
/// `project`, the pinned ones first. An entry an agent wrote and no person
/// has checked is left out: these are read as the person's own words. None
/// fades here, since the person asked for them to be remembered.
pub fn remembered(conn: &Connection, project: Option<&str>) -> Result<Option<String>, RpcError> {
    let mine = shelf::personal(conn)?;
    let recalled: HashMap<String, i64> = shelf::recalls(conn)?;
    let context = Context {
        project: project.map(str::to_owned),
        ..Context::default()
    };
    let theirs = mine
        .entries
        .values()
        .filter(|e| e.trust != Trust::Agent)
        .map(|e| (e, shelf::last_use(e, &recalled)));
    Ok(memory::render::remembered(
        &rank(theirs, &context, &[]),
        INDEX_TOKENS,
    ))
}
