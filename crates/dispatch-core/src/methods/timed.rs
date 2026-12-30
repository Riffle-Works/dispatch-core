//! Which projects this core's daily timers look after: cycles, recurring
//! tasks and housekeeping.
//!
//! A project homed on a core is that core's. A project shared with a team
//! is homed on a server that cannot read it, so no core is its home: every
//! member's core that is up to date with it runs the timers. They agree on
//! what is due: a cycle's id is its number, a recurring task's command id
//! is its template and day, and a pass finds nothing left once another
//! core's changes are here. A core that is behind waits, so it never moves
//! a task a teammate finished meanwhile, and so does one whose person the
//! project is not open to.

use kernel::methods::Ctx;

use crate::links::outbox;
use crate::methods::project::Project;
use crate::methods::task::board::Board;

/// Whether this core's timers look after `project` now.
pub fn here(ctx: &Ctx<'_>, board: &Board, project: &Project) -> bool {
    let Some(home) = &project.home else {
        return true;
    };
    // Only a sealed project's home cannot keep it. `caught_up` is never
    // true of any other.
    board.links.caught_up(&home.machine, &project.id)
        && ctx
            .kernel
            .read(|conn| outbox::pending(conn, &project.id))
            .is_ok_and(|queued| queued.is_empty())
        && Board::project(ctx, &project.id).is_ok()
}
