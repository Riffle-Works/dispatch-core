//! Roles (C2): who may change a project's people, where a caller stands in
//! a project, and whether that admits them.

use super::{Person, Role, people};
use crate::collection::{At, Refuse};
use crate::rules::Board;

/// What a person may change about themselves, without managing anyone.
fn own_profile(before: &Person, after: &Person) -> bool {
    Person {
        name: after.name.clone(),
        avatar: after.avatar.clone(),
        email: after.email.clone(),
        github: after.github.clone(),
        linear: after.linear.clone(),
        ..before.clone()
    } == *after
}

/// Whether the command's actor may change `before` into `after` (`None`
/// for absent or removed), from who manages the directory.
pub(super) fn permitted(
    at: &At<'_>,
    before: Option<&Person>,
    after: Option<&Person>,
) -> Result<(), Refuse> {
    let actor = at.stamp.actor.as_str();
    let all = people(at.board);
    let managed = all.iter().any(|(_, p)| p.role.manages());
    if !managed {
        // The first owner or admin is whoever makes themselves one.
        return match after {
            Some(p) if p.role.manages() && !p.is(actor) => Err(Refuse::conflict(
                "the first owner or admin of a directory is the one who adds themselves",
            )),
            _ => Ok(()),
        };
    }
    let others_manage = all.iter().any(|(id, p)| id != at.id && p.role.manages());
    if !others_manage && !after.is_some_and(|p| p.role.manages()) {
        return Err(Refuse::conflict(
            "the last owner or admin cannot be removed or lose the role",
        ));
    }
    if let (Some(b), Some(a)) = (before, after)
        && b.is(actor)
        && own_profile(b, a)
    {
        return Ok(());
    }
    let mine = all.iter().find(|(_, p)| p.is(actor)).map(|(_, p)| p.role);
    if !mine.is_some_and(Role::manages) {
        return Err(Refuse::conflict(
            "only an owner or admin changes this project's people",
        ));
    }
    let touches_owner = [before, after]
        .into_iter()
        .flatten()
        .any(|p| p.role == Role::Owner);
    if touches_owner && mine != Some(Role::Owner) {
        return Err(Refuse::conflict(
            "only an owner grants, changes or removes an owner",
        ));
    }
    Ok(())
}

/// Who the caller is in a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// The project lists no people.
    NoDirectory,
    /// One of its people, with this role.
    Member(Role),
    /// It lists people, and the caller is not one of them.
    Outsider,
}

/// Where the log's `actor` stands in the project `board` holds.
pub fn standing(board: &Board, actor: &str) -> Standing {
    let all = people(board);
    if all.is_empty() {
        return Standing::NoDirectory;
    }
    all.iter()
        .find(|(_, p)| p.is(actor))
        .map_or(Standing::Outsider, |(_, p)| Standing::Member(p.role))
}

/// Why a project is shut to a caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shut {
    /// They are a guest, and were not added to this shared project.
    Guest,
}

/// Whether a caller reaches a project: from where they stand in it,
/// whether they are a guest in any project on this core, and whether it is
/// shared (in a team, or linked from another machine; a project only this
/// machine holds is its person's own).
pub fn admits(here: Standing, guest: bool, shared: bool) -> Result<(), Shut> {
    match here {
        Standing::Member(_) => Ok(()),
        _ if guest && shared => Err(Shut::Guest),
        _ => Ok(()),
    }
}
