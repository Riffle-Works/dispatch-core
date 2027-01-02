//! What a waiting item's route is, decided from values: who decides its
//! kind, and which level of its chain has it. `route` reads the chain.

use super::policy::Kind;
use super::scope::Scope;

/// Waiting kinds about the place, not the task: they go to the workspace.
pub const PLACE: &[&str] = &["check-env", "release"];

/// What `level` says of an item waiting on the person.
pub const PERSON: &str = "person";

/// Where a waiting item goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// The conversation of the manager it waits on.
    Manager(String),
    /// The person, in Needs you.
    Person,
}

/// Who decides a waiting kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decider {
    /// The person, always.
    Person,
    /// As the policy says of this kind: the person under `ask`.
    Policy(Kind),
    /// A manager, which escalates what it cannot decide.
    Manager,
}

/// Who decides an item of `kind` (a gate's `gate_type` with it).
pub fn decider(kind: &str, gate_type: Option<&str>) -> Decider {
    match kind {
        "gate" => match gate_type {
            Some("tool-approval" | "scope") => Decider::Policy(Kind::Permission),
            _ => Decider::Person,
        },
        "proposal" | "departure" | "milestone-task" | "automation" | "connection" => {
            Decider::Person
        }
        "usage-limit" => Decider::Policy(Kind::Stuck),
        "review" | "pr" => Decider::Policy(Kind::Merge),
        "checks-failed"
        | super::flag::UNFINISHED
        | "failed"
        | "closed"
        | "security"
        | "pr-moved"
        | "pr-feedback" => Decider::Policy(Kind::SendBack),
        _ => Decider::Manager,
    }
}

/// One level of an item's chain, nearest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Level {
    pub scope: Scope,
    /// How it is named (`scope::name`).
    pub name: String,
    /// Whether its container is open: Main and workspaces always are.
    pub open: bool,
    /// Its manager's open conversation.
    pub manager: Option<String>,
}

/// Where an item goes, and what it says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routed {
    pub route: Route,
    /// `person`, or the level of the manager it waits on.
    pub level: String,
    /// The managers it passed through.
    pub via: Vec<String>,
}

/// A scope's level as the API spells it (`board-project`).
pub fn level_tag(scope: &Scope) -> String {
    serde_json::to_value(scope)
        .ok()
        .and_then(|v| v["level"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Route an item: `person` when its person decides it, `passed` the
/// managers that passed it up, `levels` its chain, `fallback` the latest
/// open conversation. Values in, values out.
pub fn pick(
    person: bool,
    passed: &[String],
    levels: &[Level],
    fallback: Option<(String, Scope)>,
) -> Routed {
    let nearest = levels.iter().find(|l| l.open);
    let to_person = |nearest: Option<&Level>| {
        let mut via = passed.to_vec();
        if let Some(n) = nearest
            && via.last() != Some(&n.name)
        {
            via.push(n.name.clone());
        }
        Routed {
            route: Route::Person,
            level: PERSON.into(),
            via,
        }
    };
    if person {
        return to_person(nearest);
    }
    let hit = levels
        .iter()
        .filter(|l| l.open)
        .find_map(|l| l.manager.clone().map(|m| (m, l.scope.clone())));
    match hit.or(fallback) {
        Some((c, s)) => Routed {
            route: Route::Manager(c),
            level: level_tag(&s),
            via: passed.to_vec(),
        },
        None => to_person(nearest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::methods::task::refs::TaskRef;

    fn at(id: &str, open: bool, manager: Option<&str>) -> Level {
        Level {
            scope: Scope::Milestone {
                task: TaskRef {
                    project: "p".into(),
                    id: id.into(),
                },
            },
            name: format!("the milestone {id}"),
            open,
            manager: manager.map(str::to_owned),
        }
    }

    fn main(manager: Option<&str>) -> Level {
        Level {
            scope: Scope::Main,
            name: "Main".into(),
            open: true,
            manager: manager.map(str::to_owned),
        }
    }

    #[test]
    fn the_nearest_open_manager_has_it() {
        let r = pick(
            false,
            &[],
            &[at("e-1", true, Some("c-m")), main(Some("c-0"))],
            None,
        );
        assert_eq!(r.route, Route::Manager("c-m".into()));
        assert_eq!(r.level, "milestone");
        let closed = pick(
            false,
            &[],
            &[at("e-1", false, Some("c-m")), main(Some("c-0"))],
            None,
        );
        assert_eq!(
            closed.route,
            Route::Manager("c-0".into()),
            "a closed level is passed"
        );
        assert_eq!(closed.level, "main");
        let none = pick(
            false,
            &[],
            &[at("e-1", true, None)],
            Some(("c-9".into(), Scope::Main)),
        );
        assert_eq!(none.route, Route::Manager("c-9".into()), "never dropped");
    }

    #[test]
    fn what_the_person_decides_names_the_manager_it_came_from() {
        let r = pick(
            true,
            &[],
            &[at("e-1", true, Some("c-m")), main(Some("c-0"))],
            None,
        );
        assert_eq!(r.route, Route::Person);
        assert_eq!(
            (r.level.as_str(), r.via),
            (PERSON, vec!["the milestone e-1".to_owned()])
        );
        let alone = pick(false, &[], &[at("e-1", true, None)], None);
        assert_eq!(
            alone.route,
            Route::Person,
            "no conversation open: Needs you"
        );
    }

    #[test]
    fn each_kind_has_its_decider() {
        assert_eq!(
            decider("gate", Some("tool-approval")),
            Decider::Policy(Kind::Permission)
        );
        assert_eq!(decider("gate", Some("cloud-setup")), Decider::Person);
        assert_eq!(decider("gate", Some("file-read")), Decider::Person);
        assert_eq!(decider("proposal", None), Decider::Person);
        assert_eq!(decider("question", None), Decider::Manager);
        assert_eq!(decider("pr", None), Decider::Policy(Kind::Merge));
    }
}
