//! Whose week it is, and every name the board's tasks use for them.
//!
//! A task's assignee is whatever wrote it: an import from Linear writes a
//! person's handle (`ada`), a picker or an allocation `human:ada`, and the
//! operator's own machine `human:<os user>`. So one person is all of the
//! names their directory entry goes by, never one string.

use std::collections::BTreeSet;

use home::people::{self, Person, PersonKind};
use kernel::methods::Ctx;
use kernel::rpc::RpcError;

use crate::methods::caller::operator_actor;
use crate::methods::project::Project;
use crate::methods::sync::signed_in_as;
use crate::methods::task::board::Board;

/// A person as asked for, and every assignee that is them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub person: String,
    pub names: BTreeSet<String>,
}

fn actor_of(p: &Person) -> String {
    match p.kind {
        PersonKind::Human => format!("human:{}", p.handle),
        PersonKind::Agent => format!("agent:{}", p.handle),
    }
}

/// `actor`, with and without `human:`.
fn both(actor: &str) -> [String; 2] {
    let bare = actor.strip_prefix("human:").unwrap_or(actor);
    [bare.to_owned(), format!("human:{bare}")]
}

fn names_of(p: &Person) -> impl Iterator<Item = String> + '_ {
    [p.handle.clone(), actor_of(p)]
        .into_iter()
        .chain(p.aliases.iter().cloned())
}

/// The operator among `board`'s people: the person who writes as this
/// machine's user, and the one whose Linear account (`linear`) is signed in
/// here. When those are two entries they are one human, so both count, and
/// the Linear one names them: it is the one the imported work is under. An
/// entry with another Linear account is another human who only shares this
/// machine's user name, and is left out.
///
/// The person holding this core's own key (`device`) is them whatever the
/// user name, so a user name is asked only when nobody holds it.
fn operator(
    board: &home::rules::Board,
    actors: &[&str],
    device: Option<&str>,
    linear: Option<&str>,
) -> Named {
    let all = people::people(board);
    let signed_in = linear.and_then(|id| {
        all.iter()
            .map(|(_, p)| p)
            .find(|p| p.linear.as_deref() == Some(id))
    });
    let keyed = all
        .iter()
        .map(|(_, p)| p)
        .find(|p| device.is_some_and(|d| p.devices.iter().any(|held| held == d)));
    let here = keyed.or_else(|| {
        all.iter()
            .map(|(_, p)| p)
            .find(|p| actors.iter().any(|a| p.is(a)))
    });
    let namesake = keyed.is_none()
        && signed_in.is_some()
        && here.is_some_and(|p| p.linear.is_some() && p.linear.as_deref() != linear);
    let here = here.filter(|_| !namesake);
    let person = signed_in.or(here).map_or_else(
        || actors.first().map_or_else(String::new, |a| (*a).to_owned()),
        actor_of,
    );
    let mut names = BTreeSet::new();
    if !namesake {
        names.extend(actors.iter().flat_map(|a| both(a)));
    }
    for p in [signed_in, here].into_iter().flatten() {
        names.extend(names_of(p));
    }
    Named { person, names }
}

/// The person `asked` names, by any name they go by; one the directory
/// does not know is only what was asked.
fn person(board: &home::rules::Board, asked: String) -> Named {
    let mut names: BTreeSet<String> = BTreeSet::from([asked.clone()]);
    if !asked.starts_with("agent:") {
        names.extend(both(&asked));
    }
    if let Some((_, p)) = people::find(board, &asked) {
        names.extend(names_of(&p));
    }
    Named {
        person: asked,
        names,
    }
}

/// Whoever runs this core, in `project`.
pub fn of_operator(board: &Board, ctx: &Ctx<'_>, project: &Project) -> Result<Named, RpcError> {
    // Not being able to read the sign-in only loses the Linear match.
    let linear = signed_in_as(&board.links.secrets()).ok().flatten();
    let device = board.links.secrets().device_id();
    let handle = format!("human:{}", board.sessions.reader.operator);
    let actor = operator_actor();
    ctx.kernel.read(|conn| {
        board.read(conn, project, |state, _| {
            Ok(operator(
                state,
                &[&handle, &actor],
                device.as_deref(),
                linear.as_deref(),
            ))
        })
    })
}

/// The person `asked` names in `project`.
pub fn of(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    asked: String,
) -> Result<Named, RpcError> {
    ctx.kernel
        .read(|conn| board.read(conn, project, |state, _| Ok(person(state, asked))))
}

#[cfg(test)]
mod tests {
    use home::collection::Item;
    use serde_json::{Value, json};

    use super::*;

    fn board(people: &[Value]) -> home::rules::Board {
        let mut board = home::rules::Board::default();
        let held = board.collections.entry(people::PERSON.into()).or_default();
        for p in people {
            let item = Item {
                value: p.clone(),
                rev: 1,
                created_ms: 0,
                updated_ms: 0,
                actor: "test".into(),
                removed: false,
            };
            held.insert(p["handle"].as_str().unwrap().into(), item);
        }
        board
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    const MAC: &[&str] = &["human:mac"];

    #[test]
    fn the_linear_account_signed_in_here_is_you() {
        let b = board(&[
            json!({ "handle": "ada", "linear": "u-ada" }),
            json!({ "handle": "bob", "linear": "u-bob" }),
        ]);
        let you = operator(&b, MAC, None, Some("u-ada"));
        assert_eq!(you.person, "human:ada");
        assert_eq!(you.names, set(&["ada", "human:ada", "mac", "human:mac"]));
    }

    #[test]
    fn an_entry_for_this_machines_user_and_a_linear_one_are_both_you() {
        let b = board(&[
            json!({ "handle": "owner", "aliases": ["human:mac"] }),
            json!({ "handle": "ada", "linear": "u-ada" }),
        ]);
        let you = operator(&b, MAC, None, Some("u-ada"));
        assert_eq!(you.person, "human:ada");
        assert!(
            you.names
                .is_superset(&set(&["owner", "human:owner", "ada", "human:mac"]))
        );
        let unsigned = operator(&b, MAC, None, None);
        assert_eq!(
            unsigned.person, "human:owner",
            "with no sign-in, the alias says"
        );
        assert!(!unsigned.names.contains("ada"));
    }

    #[test]
    fn a_teammate_with_this_machines_user_name_is_not_you() {
        let b = board(&[
            json!({ "handle": "mac", "linear": "u-other" }),
            json!({ "handle": "ada", "linear": "u-ada" }),
        ]);
        let you = operator(&b, MAC, None, Some("u-ada"));
        assert_eq!(you.names, set(&["ada", "human:ada"]));
    }

    #[test]
    fn whoever_holds_this_cores_key_is_you_before_a_user_name_is() {
        let b = board(&[
            json!({ "handle": "mac" }),
            json!({ "handle": "dana", "devices": ["d-1"] }),
        ]);
        assert_eq!(operator(&b, MAC, Some("d-1"), None).person, "human:dana");
        assert_eq!(operator(&b, MAC, Some("d-2"), None).person, "human:mac");
    }

    #[test]
    fn with_no_directory_you_are_this_machines_user() {
        let you = operator(&board(&[]), MAC, None, Some("u-ada"));
        assert_eq!(you.person, "human:mac");
        assert_eq!(you.names, set(&["mac", "human:mac"]));
    }

    #[test]
    fn a_person_asked_for_by_any_name_brings_all_of_them() {
        let b = board(&[json!({ "handle": "ada", "aliases": ["human:adas-mac"] })]);
        for asked in ["ada", "human:ada", "human:adas-mac"] {
            let found = person(&b, asked.into());
            assert_eq!(found.person, asked);
            assert!(
                found
                    .names
                    .is_superset(&set(&["ada", "human:ada", "human:adas-mac"]))
            );
        }
        assert_eq!(
            person(&b, "human:zed".into()).names,
            set(&["zed", "human:zed"])
        );
        assert_eq!(person(&b, "agent:x".into()).names, set(&["agent:x"]));
    }
}
