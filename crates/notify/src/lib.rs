//! Notifications, as pure functions of a project's board: who follows a
//! task (E1), what lands in a person's inbox (E2, with reminders and due
//! dates, E4), and where each kind is delivered (E3).
//!
//! Nothing here is stored on the line. The inbox is derived from what the
//! board already holds (who set a field and at which seq, comments,
//! mentions, due dates, reminders), each notification under an id that
//! never changes, so it appears once. What a person did with one (read,
//! snoozed, archived) is theirs, kept in the machine database by the core.
//!
//! Owned by lane E of `docs/plans/2026-12-06-linear-parity.md`.

pub mod delivery;
pub mod inbox;
pub mod subscribers;
mod time;

use home::Board;
use home::people;

/// The key a person goes by in subscriptions: their handle when the
/// project lists them, else the actor (`human:<user>`, `@x` as `human:x`).
pub fn key(board: &Board, who: &str) -> Option<String> {
    let who = who.trim();
    if who.is_empty() || who == "none" {
        return None;
    }
    if let Some((handle, _)) = people::find(board, who) {
        return Some(handle);
    }
    Some(match who.strip_prefix('@') {
        Some(handle) => format!("human:{handle}"),
        None => who.to_owned(),
    })
}

/// Who an inbox is for: the operator, as the project knows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    /// Their key in this project (see [`key`]).
    pub key: String,
    /// Every actor they write as.
    pub actors: Vec<String>,
}

impl Me {
    /// The operator writing as `actor`, in the project `board` holds.
    pub fn of(board: &Board, actor: &str) -> Me {
        Me::at(board, actor, None)
    }

    /// The operator writing as `actor` on the core whose key is `device`.
    pub fn at(board: &Board, actor: &str, device: Option<&str>) -> Me {
        match people::operator(board, actor, device) {
            Some((handle, person)) => {
                let mut actors = person.aliases.clone();
                actors.push(format!("human:{handle}"));
                // A user name another person writes as is theirs, though
                // this computer has the same one.
                if people::me(board, actor).is_none_or(|(id, _)| id == person.handle) {
                    actors.push(actor.to_owned());
                }
                Me {
                    key: handle,
                    actors,
                }
            }
            None => Me {
                key: actor.to_owned(),
                actors: vec![actor.to_owned()],
            },
        }
    }

    /// Whether `who` (an actor, handle or `@handle`) is this person.
    pub fn is(&self, board: &Board, who: &str) -> bool {
        self.actors.iter().any(|a| a == who) || key(board, who).as_deref() == Some(&self.key)
    }
}
