//! `policy.get` and `policy.set`: the person reads and edits, per kind of
//! decision, whether managers decide, propose or ask. An Overseer asking
//! to change it always proposes the change through a gate showing the mode
//! before and after: the person confirms a change to their own policy
//! explicitly, never by words an Overseer relays.

use kernel::Kernel;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use kernel::store::Migration;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::act::ActParams;
use super::act_api::{Action, ask_to_act};
use super::policy::{self, Kind, Mode, Scope};
use super::words::one_line;
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "overseer/0015-policy",
    sql: "CREATE TABLE overseer_policy (
              kind TEXT NOT NULL,
              scope TEXT NOT NULL,
              mode TEXT NOT NULL,
              PRIMARY KEY (kind, scope)
          );",
}];

/// The action kind an Overseer's change to the policy is asked as.
pub const SET_POLICY: &str = "set-policy";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetParams {
    /// Where to read it for; left out, everywhere (Main).
    scope: Option<Scope>,
}

/// A change to the policy: `kind` is now `mode` for `scope`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub kind: Kind,
    pub mode: Mode,
    /// Where it applies; left out, everywhere.
    pub scope: Option<Scope>,
}

/// One kind's mode where it was read.
#[derive(Debug, Serialize, JsonSchema)]
struct Row {
    kind: Kind,
    mode: Mode,
    /// Where it comes from: `default` (the built-in table), `global` (the
    /// person's own, everywhere) or `workspace:<project id>`.
    from: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Policy {
    /// Every kind of decision, in the table's order.
    policy: Vec<Row>,
}

/// `scope` with its project resolved to the project's id.
fn pinned(conn: &Connection, scope: Option<&Scope>) -> Result<Scope, RpcError> {
    Ok(match scope {
        None | Some(Scope::Main) => Scope::Main,
        Some(Scope::Workspace { project }) => Scope::Workspace {
            project: crate::methods::project::resolve(conn, project)?.id,
        },
    })
}

fn read(conn: &Connection, scope: Option<&Scope>) -> Result<Policy, RpcError> {
    let scope = pinned(conn, scope)?;
    let mut rows = Vec::new();
    for kind in Kind::ALL {
        let (mode, from) = policy::resolved(conn, kind, &scope)?;
        rows.push(Row { kind, mode, from });
    }
    Ok(Policy { policy: rows })
}

/// Write `change`. Answers it in words.
pub fn apply(kernel: &Kernel, change: &Change) -> Result<String, RpcError> {
    kernel.write(|w| {
        let scope = pinned(w.conn(), change.scope.as_ref())?;
        w.conn().execute(
            "INSERT OR REPLACE INTO overseer_policy (kind, scope, mode) VALUES (?1, ?2, ?3)",
            (change.kind.name(), policy::key(&scope), change.mode.name()),
        )?;
        Ok(())
    })?;
    Ok(words(change, None))
}

/// The mode `change` replaces, and where that came from, in words: what
/// the person sees beside the new mode.
pub fn before(conn: &Connection, change: &Change) -> Result<String, RpcError> {
    let scope = pinned(conn, change.scope.as_ref())?;
    let (mode, from) = policy::resolved(conn, change.kind, &scope)?;
    Ok(format!("{} ({from})", mode.name()))
}

/// A change in words, for the person deciding and the outcome: from
/// `was`, when known, to its mode.
pub fn words(change: &Change, was: Option<&str>) -> String {
    let at = match &change.scope {
        None | Some(Scope::Main) => "everywhere".to_owned(),
        Some(Scope::Workspace { project }) => {
            format!("on project {}", one_line(project, 80))
        }
    };
    let from = was.map_or_else(String::new, |w| format!(" from {}", one_line(w, 80)));
    format!(
        "set {} decisions {at}{from} to {}",
        change.kind.name(),
        change.mode.name()
    )
}

/// Kinds an Overseer may never set to `decide` for itself: what cannot be
/// undone, keys and accounts, and anything outside the company.
const NEVER_ITS_OWN: [Kind; 3] = [Kind::Irreversible, Kind::Keys, Kind::Outside];

/// What the Overseer's change asks as: an action on the scope's project,
/// or none for everywhere.
fn as_action(change: &Change) -> ActParams {
    let project = match &change.scope {
        Some(Scope::Workspace { project }) => project.clone(),
        None | Some(Scope::Main) => String::new(),
    };
    ActParams {
        policy: Some(change.clone()),
        ..ActParams::of(SET_POLICY, &project)
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Set {
    /// The policy as it stands for the change's scope.
    policy: Vec<Row>,
    /// For an Overseer's change: the action proposing it, `queued` until
    /// its person says yes.
    action: Option<Action>,
}

fn set(board: &Board, ctx: &Ctx<'_>, change: &Change) -> Result<Set, RpcError> {
    let action = if ctx.caller.session_row().is_some() {
        if change.mode == Mode::Decide && NEVER_ITS_OWN.contains(&change.kind) {
            return Err(RpcError::new(
                ErrorKind::Forbidden,
                format!(
                    "the Overseer never sets {} decisions to decide; only your person can",
                    change.kind.name()
                ),
            ));
        }
        // The proposal names its project by id: a rename before the yes
        // changes nothing.
        let scope = ctx.kernel.read(|c| pinned(c, change.scope.as_ref()))?;
        let change = Change {
            scope: Some(scope),
            ..change.clone()
        };
        Some(ask_to_act(board, ctx, &as_action(&change))?)
    } else {
        apply(ctx.kernel, change)?;
        None
    };
    let policy = ctx.kernel.read(|c| read(c, change.scope.as_ref()))?.policy;
    Ok(Set { policy, action })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(MIGRATIONS);
    table.add(
        method(
            "policy.get",
            "Per kind of decision, whether managers decide it, propose it for the person's \
             yes, or ask the person; and where each mode comes from.\n\nWith `scope`, as it \
             applies there: a workspace project's own override first, then the person's \
             global one, then the built-in default.",
            |ctx, p: GetParams| ctx.kernel.read(|c| read(c, p.scope.as_ref())),
        )
        .access(Access::Overseer),
    );
    let b = board.clone();
    table.add(
        method(
            "policy.set",
            "Set whether managers decide, propose or ask a kind of decision, everywhere or \
             for one workspace project.\n\nFrom the person, it applies at once. From the \
             Overseer, it is always a proposal in Needs you showing the mode before and \
             after, which applies only on the person's explicit yes there (never on their \
             words in the conversation). The Overseer can never set irreversible, keys or \
             outside decisions to decide.",
            move |ctx, p: Change| set(&b, ctx, &p),
        )
        .access(Access::Overseer),
    );
}
