//! `overseer.cleanWorktrees`: the Overseer cleaning up worktrees, when its
//! person asks. It reads first (`worktrees.usage`, a `worktrees.clean` dry
//! run), then names the folders to clean, and consent works as for every
//! other action.

use kernel::Kernel;
use kernel::methods::{Access, Caller, MethodTable, Transport, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::act::{ActParams, Outcome};
use super::act_api::ask_to_act;
use super::words::one_line;
use crate::methods::task::board::Board;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CleanParams {
    /// The project whose person asked: where the gate shows. The clean
    /// itself covers exactly `paths`, whichever project they are in.
    project: String,
    /// The worktree folders to clean, as a `worktrees.clean` dry run listed
    /// them. Each is removed or has its build output deleted, by the same
    /// rules; anything not listed is left.
    paths: Vec<String>,
    /// Why, for the person deciding when it asks them.
    why: Option<String>,
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "overseer.cleanWorktrees",
            "Clean up worktrees a `worktrees.clean` dry run listed: remove the ones whose \
             work is done and delete build output in idle ones, by the same rules, never \
             one with uncommitted or unpushed work.\n\nTaken at once when its person is the \
             one asking, asked for it in their own words this turn, or granted \
             `clean-worktrees`; otherwise it waits on them through a gate: `queued`, not done.",
            move |ctx, p: CleanParams| {
                let asked = ActParams {
                    paths: Some(p.paths),
                    why: p.why,
                    ..ActParams::of("clean-worktrees", &p.project)
                };
                ask_to_act(&b, ctx, &asked)
            },
        )
        .access(Access::Overseer),
    );
}

/// Clean the worktrees the action names.
pub fn carry_out(kernel: &Kernel, p: &ActParams) -> Result<Outcome, RpcError> {
    let done = kernel.call(
        Caller::new(Transport::InProcess),
        "worktrees.clean",
        json!({ "only": p.paths }),
    )?;
    came_to(&done).map(Outcome::said)
}

/// What a clean did, and each path it left and why; an error when it
/// cleaned none.
fn came_to(done: &Value) -> Result<String, RpcError> {
    // Paths and git's words may be an agent's: kept to one plain line.
    let plain = |v: &Value| one_line(v.as_str().unwrap_or_default(), 300);
    let (mut removed, mut pruned, mut left) = (0, Vec::new(), Vec::new());
    for i in done["items"].as_array().into_iter().flatten() {
        let (path, why) = (plain(&i["path"]), plain(&i["why"]));
        match (i["action"].as_str(), &i["error"]) {
            (Some("keep"), _) => left.push(format!("{path} ({why})")),
            (_, error) if !error.is_null() => left.push(format!("{path} ({})", plain(error))),
            (Some("prune"), _) => pruned.push(format!("{path} ({why})")),
            _ => removed += 1,
        }
    }
    for path in done["notFound"].as_array().into_iter().flatten() {
        let path = plain(path);
        left.push(format!("{path} (no project here has a worktree there)"));
    }
    if removed == 0 && pruned.is_empty() {
        let why = if left.is_empty() {
            "nothing was there to clean".to_owned()
        } else {
            left.join("; ")
        };
        return Err(RpcError::conflict(format!(
            "no worktree was cleaned: {why}"
        )));
    }
    let mut did = Vec::new();
    if removed > 0 {
        let s = if removed == 1 { "" } else { "s" };
        did.push(format!("removed {removed} worktree{s}"));
    }
    if !pruned.is_empty() {
        did.push(format!(
            "deleted only build output in {}",
            pruned.join("; ")
        ));
    }
    let freed = done["freedBytes"].as_u64().unwrap_or(0) / (1024 * 1024);
    did.push(format!("freed {freed} MiB"));
    if !left.is_empty() {
        did.push(format!("not cleaned: {}", left.join("; ")));
    }
    Ok(did.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clean_that_did_nothing_is_an_error_naming_each_path_and_why() {
        let err = came_to(
            &json!({ "freedBytes": 0, "notFound": ["/w/gone"], "items": [
            { "path": "/w/kept", "action": "keep", "why": "its run is live" },
            { "path": "/w/failed", "action": "remove", "why": "its run landed or closed",
              "error": "fatal:\nno" },
        ] }),
        )
        .unwrap_err();
        for told in [
            "/w/kept (its run is live)",
            "/w/failed (fatal: no)",
            "/w/gone (no project here",
        ] {
            assert!(err.message.contains(told), "{}", err.message);
        }
        assert!(came_to(&json!({ "items": [] })).is_err());
    }

    #[test]
    fn a_partial_clean_says_what_went_and_what_stayed() {
        let said = came_to(&json!({ "freedBytes": 3 * 1024 * 1024, "items": [
            { "path": "/w/a", "action": "remove", "why": "done" },
            { "path": "/w/b", "action": "prune", "why": "idle 30 hours" },
            { "path": "/w/c", "action": "keep", "why": "its run is live" },
        ] }))
        .unwrap();
        assert_eq!(
            said,
            "removed 1 worktree, deleted only build output in /w/b (idle 30 hours), \
             freed 3 MiB, not cleaned: /w/c (its run is live)"
        );
    }
}
