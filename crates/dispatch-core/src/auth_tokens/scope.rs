//! What a personal API token's scope lets it call: an explicit list of
//! board methods, never a guess from a name.
//!
//! A `read` token calls only [`READS`]; a `write` token those and
//! [`WRITES`]. Anything else is refused, so a new method is closed to
//! tokens until it is added here on purpose. No token calls a method that
//! takes a path on the core's machine, streams events (which would outlive
//! a revocation), reaches another machine, runs a program or controls the
//! core.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A token's scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Only methods that read.
    Read,
    /// Methods that read and change the board, as the operator.
    Write,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Write => "write",
        }
    }

    pub fn parse(text: &str) -> Option<Scope> {
        match text {
            "read" => Some(Scope::Read),
            "write" => Some(Scope::Write),
            _ => None,
        }
    }
}

/// Methods a `read` token may call.
pub const READS: &[&str] = &[
    "audit.list",
    "collection.list",
    "doc.diff",
    "doc.get",
    "doc.list",
    "doc.search",
    "doc.tree",
    "memory.get",
    "memory.list",
    "memory.search",
    "milestone.progress",
    "project.list",
    "task.branch",
    "task.children",
    "task.get",
    "task.history",
    "task.list",
    "task.next",
    "task.ref",
    "task.trash",
];

/// Methods a `write` token may call besides [`READS`]: what changes the
/// board, and nothing that reads a path or acts beyond it.
pub const WRITES: &[&str] = &[
    "doc.create",
    "doc.edit",
    "doc.link",
    "doc.move",
    "doc.revert",
    "doc.save",
    "task.append",
    "task.claim",
    "task.comment",
    "task.create",
    "task.detach",
    "task.link",
    "task.move",
    "task.release",
    "task.remove",
    "task.restore",
    "task.set",
    "task.setMany",
];

/// Whether a token of `scope` may call `method`, which takes file paths
/// when `takes_paths`; `Err` says why not.
pub fn allows(scope: Scope, method: &str, takes_paths: bool) -> Result<(), String> {
    if takes_paths {
        return Err(format!(
            "a personal API token may not call `{method}`: it takes a path on the core's machine"
        ));
    }
    if READS.contains(&method) {
        return Ok(());
    }
    if WRITES.contains(&method) {
        return match scope {
            Scope::Write => Ok(()),
            Scope::Read => Err(format!(
                "a read token may not call `{method}`; it needs a write token"
            )),
        };
    }
    Err(format!("a personal API token may not call `{method}`"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_token_reads_and_never_writes() {
        for m in [
            "task.list",
            "task.get",
            "audit.list",
            "task.history",
            "project.list",
        ] {
            assert_eq!(allows(Scope::Read, m, false), Ok(()), "{m}");
        }
        for m in ["task.set", "task.create", "task.remove"] {
            assert!(allows(Scope::Read, m, false).is_err(), "{m}");
            assert_eq!(allows(Scope::Write, m, false), Ok(()), "{m}");
        }
    }

    #[test]
    fn anything_unlisted_or_reaching_past_the_board_is_refused() {
        for scope in [Scope::Read, Scope::Write] {
            for m in [
                "core.stop",
                "core.auth",
                "token.create",
                "session.auth",
                "events.subscribe",
                "file.read",
                "machine.call",
                "terminal.run",
                "team.invite",
                "project.add",
                "a.new.method",
                "doc.status",
                "doc.review",
                "doc.decide",
            ] {
                assert!(allows(scope, m, false).is_err(), "{m}");
            }
            // Even a listed method, were it to take a path.
            assert!(allows(scope, "task.set", true).is_err());
        }
    }
}
