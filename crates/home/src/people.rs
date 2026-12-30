//! People (C1): a project's `person` collection, as pure rules.
//!
//! A person's id is their handle. Being in a project's `person` collection
//! makes them one of its people (a member, in Linear's words). A person is
//! human or an agent, and has a name, an avatar, an email, their devices,
//! and their GitHub and Linear ids. Every name a person goes by (handle,
//! actor, alias, email, login) finds one person, so assignees, creators and
//! mentions resolve to people; `me` is resolved from the caller's actor.
//!
//! A person's role (C2, in [`roles`]) says what else they may do: an
//! owner or admin manages the project's people and settings, and only an
//! owner grants, changes or removes an owner; a member works in the
//! project; a guest works only in the shared projects they were added to.
//! The rules check who acts by the command's actor, so they hold on every
//! core that applies the line.
//!
//! A project may be private (C3, in [`access`]): then it is shut to
//! anyone who is not one of its people.
//!
//! Owned by lane C of `docs/plans/2026-12-06-linear-parity.md`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::collection::{At, Change, Item, Kind, Op, Refuse};
use crate::rules::Board;

mod access;
mod roles;

pub use access::{ACCESS, PROJECT, is_private};
pub use roles::{Shut, Standing, admits, standing};

/// The kind holding a project's people.
pub const PERSON: &str = "person";

pub const KINDS: &[Kind] = &[
    Kind {
        name: PERSON,
        lane: "C",
        decide,
    },
    Kind {
        name: ACCESS,
        lane: "C",
        decide: access::decide,
    },
];

/// What a person may do in a project, least to most.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Guest,
    #[default]
    Member,
    Admin,
    Owner,
}

impl Role {
    /// Whether this role manages people and settings.
    pub fn manages(self) -> bool {
        matches!(self, Role::Admin | Role::Owner)
    }
}

/// A person, or an agent that is assigned work like one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PersonKind {
    #[default]
    Human,
    Agent,
}

/// One of a project's people, as the line holds them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Person {
    /// Their id: lower case letters, digits, `.`, `_` and `-`.
    pub handle: String,
    /// The name shown for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// An `https://` image, or an `asset:` name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default)]
    pub kind: PersonKind,
    #[serde(default)]
    pub role: Role,
    /// Their devices' key ids in the team.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    /// Who else they act as in the log, such as `human:<os user>` on a
    /// machine whose user name is not their handle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Their GitHub login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    /// Their Linear user id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linear: Option<String>,
}

impl Person {
    /// Whether the log's `actor` is this person.
    pub fn is(&self, actor: &str) -> bool {
        let own = match self.kind {
            PersonKind::Human => actor.strip_prefix("human:"),
            PersonKind::Agent => actor.strip_prefix("agent:"),
        };
        own == Some(self.handle.as_str()) || self.aliases.iter().any(|a| a == actor)
    }
}

/// The live people of a board, by handle.
pub fn people(board: &Board) -> Vec<(String, Person)> {
    board
        .collections
        .get(PERSON)
        .into_iter()
        .flatten()
        .filter(|(_, item)| !item.removed)
        .filter_map(|(id, item)| Some((id.clone(), parse(&item.value).ok()?)))
        .collect()
}

/// The person `who` names: a handle (`wyat`, `@wyat`), an actor
/// (`human:wyat`, an alias), an email, a GitHub login or a Linear id, in
/// that order. `me` is the caller's to resolve, with [`me`].
pub fn find(board: &Board, who: &str) -> Option<(String, Person)> {
    let who = who.trim();
    let handle = who.strip_prefix('@').unwrap_or(who);
    let all = people(board);
    let by = |hit: &dyn Fn(&Person) -> bool| all.iter().find(|(_, p)| hit(p)).cloned();
    by(&|p| p.handle == handle)
        .or_else(|| by(&|p| p.is(who)))
        .or_else(|| by(&|p| same(p.email.as_deref(), who)))
        .or_else(|| by(&|p| same(p.github.as_deref(), handle)))
        .or_else(|| by(&|p| p.linear.as_deref() == Some(who)))
}

/// The person the log's `actor` is, if any.
pub fn me(board: &Board, actor: &str) -> Option<(String, Person)> {
    people(board).into_iter().find(|(_, p)| p.is(actor))
}

/// The person at the core whose key is `device` and whose log actor is
/// `actor`. The key names one person and is proved to the team; a user name
/// is only what their computer calls them, so the key is asked first.
pub fn operator(board: &Board, actor: &str, device: Option<&str>) -> Option<(String, Person)> {
    device
        .and_then(|d| {
            people(board).into_iter().find(|(_, p)| {
                p.kind == PersonKind::Human && p.devices.iter().any(|held| held == d)
            })
        })
        .or_else(|| me(board, actor))
}

fn same(held: Option<&str>, who: &str) -> bool {
    held.is_some_and(|h| h.eq_ignore_ascii_case(who))
}

fn parse(value: &Value) -> Result<Person, Refuse> {
    serde_json::from_value(value.clone())
        .map_err(|e| Refuse::invalid(format!("not a person this directory holds: {e}")))
}

fn one_line(what: &str, text: &str, max: usize) -> Result<(), Refuse> {
    if text.trim().is_empty() || text.len() > max || text.chars().any(char::is_control) {
        return Err(Refuse::invalid(format!(
            "{what} is one line of at most {max} bytes"
        )));
    }
    Ok(())
}

/// Whether a handle is one this directory takes.
pub fn valid_handle(handle: &str) -> bool {
    let mut chars = handle.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && handle.len() <= 39
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
}

fn check(id: &str, p: &Person) -> Result<(), Refuse> {
    if !valid_handle(&p.handle) {
        return Err(Refuse::invalid(
            "a handle is up to 39 lower case letters, digits, `.`, `_` or `-`",
        ));
    }
    if p.handle != id {
        return Err(Refuse::invalid("a person's id is their handle"));
    }
    if let Some(name) = &p.name {
        one_line("a name", name, 100)?;
    }
    if let Some(email) = &p.email {
        one_line("an email", email, 254)?;
        if !email.contains('@') || email.starts_with('@') || email.contains(' ') {
            return Err(Refuse::invalid(format!(
                "`{email}` is not an email address"
            )));
        }
    }
    if let Some(avatar) = &p.avatar {
        one_line("an avatar", avatar, 2000)?;
        if !(avatar.starts_with("https://") || avatar.starts_with("asset:")) {
            return Err(Refuse::invalid(
                "an avatar is an `https://` address or an `asset:` name",
            ));
        }
    }
    if let Some(login) = &p.github {
        one_line("a GitHub login", login, 39)?;
        if !login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(Refuse::invalid(format!("`{login}` is not a GitHub login")));
        }
    }
    if let Some(linear) = &p.linear {
        one_line("a Linear id", linear, 100)?;
    }
    for d in &p.devices {
        one_line("a device", d, 200)?;
    }
    for a in &p.aliases {
        one_line("an alias", a, 200)?;
        if !(a.starts_with("human:") || a.starts_with("agent:")) {
            return Err(Refuse::invalid(
                "an alias is an actor: `human:<user>` or `agent:<name>`",
            ));
        }
    }
    Ok(())
}

/// Refuse a person who shares an email, login, device or alias with
/// another, so every name finds one person.
fn unique(at: &At<'_>, p: &Person) -> Result<(), Refuse> {
    for (id, item) in at.others() {
        let Ok(other) = parse(&item.value) else {
            continue;
        };
        let clash = if p.email.is_some()
            && same(other.email.as_deref(), p.email.as_deref().unwrap_or(""))
        {
            Some("email")
        } else if p.github.is_some()
            && same(other.github.as_deref(), p.github.as_deref().unwrap_or(""))
        {
            Some("GitHub login")
        } else if p.linear.is_some() && other.linear == p.linear {
            Some("Linear id")
        } else if p.devices.iter().any(|d| other.devices.contains(d)) {
            Some("device")
        } else if p.aliases.iter().any(|a| other.is(a)) || other.aliases.iter().any(|a| p.is(a)) {
            Some("alias")
        } else {
            None
        };
        if let Some(what) = clash {
            return Err(Refuse::conflict(format!("`{id}` already has that {what}")));
        }
    }
    Ok(())
}

fn decide(at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    let op: Op = serde_json::from_value(op.clone())
        .map_err(|e| Refuse::invalid(format!("not an op this collection takes: {e}")))?;
    let next: Map<String, Value> = match op {
        Op::Remove => {
            let Some(item) = current else {
                return Err(Refuse::not_found(format!("no person `{}`", at.id)));
            };
            roles::permitted(at, Some(&parse(&item.value)?), None)?;
            access::keeps_someone(at.board)?;
            return Ok(Change::Remove);
        }
        Op::Put { value } => match value {
            Value::Object(map) => map,
            _ => return Err(Refuse::invalid("a person is an object")),
        },
        // A patch sets the keys it names; `null` clears one.
        Op::Patch { fields } => {
            let Some(item) = current else {
                return Err(Refuse::not_found(format!("no person `{}`", at.id)));
            };
            let mut map = item.value.as_object().cloned().unwrap_or_default();
            for (k, v) in fields {
                if v.is_null() {
                    map.remove(&k);
                } else {
                    map.insert(k, v);
                }
            }
            map
        }
    };
    let after = parse(&Value::Object(next))?;
    check(at.id, &after)?;
    unique(at, &after)?;
    let before = current.map(|item| parse(&item.value)).transpose()?;
    roles::permitted(at, before.as_ref(), Some(&after))?;
    let value = serde_json::to_value(&after).map_err(|e| Refuse::invalid(e.to_string()))?;
    if current.is_some_and(|item| item.value == value) {
        return Ok(Change::Unchanged);
    }
    Ok(Change::Put(value))
}
