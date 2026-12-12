//! `overseer.cleanWorktrees`: the Overseer cleaning up worktrees, when its
//! person asks. It reads first (`worktrees.usage`, a `worktrees.clean` dry
//! run), then names the folders to clean, and consent works as for every
//! other action.

use kernel::methods::{Access, MethodTable, method};
use schemars::JsonSchema;
use serde::Deserialize;

use super::act::ActParams;
use super::act_api::ask_to_act;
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
