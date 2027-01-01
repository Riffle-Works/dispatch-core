//! The policy: for each kind of decision, whether a manager decides it,
//! proposes it for its person's yes, or asks them. The defaults are the
//! design's table; the person overrides any kind everywhere or per
//! workspace project. Values in, values out, but for one read of the
//! overrides.

use kernel::rpc::RpcError;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What a manager may do with a decision of one kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// The manager does it and logs it.
    Decide,
    /// The manager prepares it and waits for its person's yes; their own
    /// words in a conversation are that yes.
    Propose,
    /// Its person decides, always: no grant and no manager answers it.
    Ask,
}

/// A kind of decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// How to build it, which approach; starting work.
    Approach,
    /// Split a task, add follow-ups, reorder inside a milestone.
    Split,
    /// Send work back, retry.
    SendBack,
    /// Merge green work, land a milestone.
    Merge,
    /// Cut a release.
    Release,
    /// An agent's permission prompts, within the person's rules.
    Permission,
    /// Small UI calls.
    UiCall,
    /// Secrets, sign-ins, API keys, billing.
    Keys,
    /// Posting, messaging people, others' repos, spending money.
    Outside,
    /// What cannot be undone: deleting data, force-push, wiping.
    Irreversible,
    /// New or killed projects, cutting scope, conflicts between projects.
    Direction,
    /// The same thing failed three times below, or usage limits hit.
    Stuck,
}

impl Kind {
    pub const ALL: [Kind; 12] = [
        Kind::Approach,
        Kind::Split,
        Kind::SendBack,
        Kind::Merge,
        Kind::Release,
        Kind::Permission,
        Kind::UiCall,
        Kind::Keys,
        Kind::Outside,
        Kind::Irreversible,
        Kind::Direction,
        Kind::Stuck,
    ];

    /// Its name, as the API and the table spell it.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Approach => "approach",
            Kind::Split => "split",
            Kind::SendBack => "send-back",
            Kind::Merge => "merge",
            Kind::Release => "release",
            Kind::Permission => "permission",
            Kind::UiCall => "ui-call",
            Kind::Keys => "keys",
            Kind::Outside => "outside",
            Kind::Irreversible => "irreversible",
            Kind::Direction => "direction",
            Kind::Stuck => "stuck",
        }
    }

    pub fn parse(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }

    /// The design's table.
    pub fn default_mode(self) -> Mode {
        match self {
            Kind::Split | Kind::SendBack | Kind::Permission | Kind::UiCall => Mode::Decide,
            Kind::Approach | Kind::Merge | Kind::Release => Mode::Propose,
            Kind::Keys | Kind::Outside | Kind::Irreversible | Kind::Direction | Kind::Stuck => {
                Mode::Ask
            }
        }
    }
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Decide => "decide",
            Mode::Propose => "propose",
            Mode::Ask => "ask",
        }
    }

    fn parse(name: &str) -> Option<Mode> {
        [Mode::Decide, Mode::Propose, Mode::Ask]
            .into_iter()
            .find(|m| m.name() == name)
    }

    /// How much it holds a manager back.
    fn rank(self) -> u8 {
        match self {
            Mode::Decide => 0,
            Mode::Propose => 1,
            Mode::Ask => 2,
        }
    }
}

/// The strictest of `modes`; `decide` when there are none.
pub fn strictest(modes: impl IntoIterator<Item = Mode>) -> Mode {
    modes
        .into_iter()
        .max_by_key(|m| m.rank())
        .unwrap_or(Mode::Decide)
}

/// Where a manager works, as far as the policy reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "level", rename_all = "kebab-case")]
pub enum Scope {
    /// Everything: Main.
    Main,
    /// One workspace project, by id or name.
    Workspace { project: String },
}

/// The key overrides of everywhere are stored under.
pub const GLOBAL: &str = "global";

/// The key an override for `scope` is stored under.
pub fn key(scope: &Scope) -> String {
    match scope {
        Scope::Main => GLOBAL.into(),
        Scope::Workspace { project } => format!("workspace:{project}"),
    }
}

/// The keys an override for `scope` may sit under, the most specific first.
pub fn chain(scope: &Scope) -> Vec<String> {
    match scope {
        Scope::Main => vec![GLOBAL.into()],
        Scope::Workspace { .. } => vec![key(scope), GLOBAL.into()],
    }
}

/// The mode of `kind` for `scope` and where it comes from: the override
/// at the most specific key of `chain` that has one, else `default`.
pub fn resolved(conn: &Connection, kind: Kind, scope: &Scope) -> Result<(Mode, String), RpcError> {
    for at in chain(scope) {
        let set: Option<String> = conn
            .query_row(
                "SELECT mode FROM overseer_policy WHERE kind = ?1 AND scope = ?2",
                (kind.name(), &at),
                |r| r.get(0),
            )
            .optional()?;
        if let Some(mode) = set.as_deref().and_then(Mode::parse) {
            return Ok((mode, at));
        }
    }
    Ok((kind.default_mode(), "default".into()))
}

/// The mode of `kind` for `scope`: the most specific override, else the
/// default.
pub fn mode(conn: &Connection, kind: Kind, scope: &Scope) -> Result<Mode, RpcError> {
    Ok(resolved(conn, kind, scope)?.0)
}

/// The kind of decision an Overseer action is, when it is one the policy
/// covers. A watch and a change to the policy itself are none: a watch
/// always asks, and a change to the policy is always a proposal.
pub fn of_action(action: &str) -> Option<Kind> {
    match action {
        "requeue" | "send-back" | "message-run" => Some(Kind::SendBack),
        "split" | "create-task" | "edit-task" => Some(Kind::Split),
        "dispatch" | "start-run" | "dispatch-milestone" | "move-run" | "create-plan" => {
            Some(Kind::Approach)
        }
        // Speaking as the person, or handing their work to someone else,
        // reaches past the company: lowering `approach` never allows it.
        "send-as-person" | "reassign" => Some(Kind::Outside),
        "merge" | "land" => Some(Kind::Merge),
        _ => None,
    }
}

/// The mode for an action needing `kinds` (each an action kind) on
/// `scope`: the strictest of theirs, and `propose` for one the policy does
/// not cover.
pub fn of_kinds(conn: &Connection, kinds: &[&str], scope: &Scope) -> Result<Mode, RpcError> {
    let mut modes = Vec::new();
    for k in kinds {
        modes.push(match of_action(k) {
            Some(kind) => mode(conn, kind, scope)?,
            None => Mode::Propose,
        });
    }
    Ok(strictest(modes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(super::super::policy_api::MIGRATIONS[0].sql)
            .unwrap();
        conn
    }

    fn set(conn: &Connection, kind: Kind, scope: &str, mode: Mode) {
        conn.execute(
            "INSERT OR REPLACE INTO overseer_policy (kind, scope, mode) VALUES (?1, ?2, ?3)",
            (kind.name(), scope, mode.name()),
        )
        .unwrap();
    }

    #[test]
    fn the_most_specific_override_wins() {
        let conn = table();
        let here = Scope::Workspace {
            project: "p-1".into(),
        };
        assert_eq!(
            resolved(&conn, Kind::Merge, &here).unwrap(),
            (Mode::Propose, "default".into())
        );
        set(&conn, Kind::Merge, GLOBAL, Mode::Decide);
        assert_eq!(
            resolved(&conn, Kind::Merge, &here).unwrap(),
            (Mode::Decide, GLOBAL.into())
        );
        set(&conn, Kind::Merge, "workspace:p-1", Mode::Ask);
        assert_eq!(mode(&conn, Kind::Merge, &here).unwrap(), Mode::Ask);
        assert_eq!(
            mode(&conn, Kind::Merge, &Scope::Main).unwrap(),
            Mode::Decide
        );
        let elsewhere = Scope::Workspace {
            project: "p-2".into(),
        };
        assert_eq!(mode(&conn, Kind::Merge, &elsewhere).unwrap(), Mode::Decide);
    }

    #[test]
    fn an_action_takes_the_strictest_mode_of_what_it_needs() {
        let conn = table();
        let s = Scope::Main;
        assert_eq!(of_kinds(&conn, &["create-task"], &s).unwrap(), Mode::Decide);
        assert_eq!(
            of_kinds(&conn, &["create-task", "dispatch"], &s).unwrap(),
            Mode::Propose,
            "creating and starting work is an approach"
        );
        assert_eq!(of_kinds(&conn, &["watch"], &s).unwrap(), Mode::Propose);
        set(&conn, Kind::Approach, GLOBAL, Mode::Decide);
        for speaks in ["send-as-person", "reassign"] {
            assert_eq!(
                of_kinds(&conn, &[speaks], &s).unwrap(),
                Mode::Ask,
                "lowering approach never lets it {speaks}"
            );
        }
        set(&conn, Kind::Split, GLOBAL, Mode::Ask);
        assert_eq!(
            of_kinds(&conn, &["create-task", "dispatch"], &s).unwrap(),
            Mode::Ask
        );
    }

    #[test]
    fn every_kind_reads_back_by_its_name() {
        for kind in Kind::ALL {
            assert_eq!(Kind::parse(kind.name()), Some(kind));
            let json = serde_json::to_value(kind).unwrap();
            assert_eq!(json, kind.name());
        }
        assert_eq!(Kind::parse("requeue"), None);
    }
}
