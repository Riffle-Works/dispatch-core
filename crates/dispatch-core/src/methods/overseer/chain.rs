//! Who a board container's manager answers to, as the core records it.
//!
//! A board's `parent` and `initiatives` fields can be edited by agents, so
//! the chain a manager escalates along is never read from them live. Only
//! the person records it (`overseer.chain`): naming the manager above, or
//! adopting what the board says at that moment. A field an agent changes
//! afterwards moves no manager until the person records it again.
//!
//! With nothing recorded, a milestone answers to its own board's workspace
//! and a board project or initiative to Main: places no field edit moves.

use kernel::Kernel;
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::scope::{self, Scope};
use crate::methods::task::refs::TaskRef;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "overseer/0015-chain",
    sql: "CREATE TABLE overseer_chain (
              scope TEXT PRIMARY KEY,
              above TEXT NOT NULL,
              at_ms INTEGER NOT NULL
          );",
}];

fn key(scope: &Scope) -> String {
    serde_json::to_string(scope).unwrap_or_default()
}

/// The manager above `scope` as recorded, if it was.
pub fn recorded(conn: &Connection, scope: &Scope) -> Result<Option<Scope>, RpcError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT above FROM overseer_chain WHERE scope = ?1",
            [key(scope)],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|r| serde_json::from_str(&r).ok()))
}

/// Where a board scope sits when nothing is recorded.
pub fn fallback(scope: &Scope) -> Scope {
    match scope {
        Scope::Milestone { task } => Scope::Workspace {
            project: task.project.clone(),
        },
        _ => Scope::Main,
    }
}

/// Whether `above` may sit over `scope`: one level up its own chain.
/// Values in, verdict out.
pub fn fits(scope: &Scope, above: &Scope) -> bool {
    match (scope, above) {
        (Scope::Milestone { task }, Scope::Workspace { project }) => task.project == *project,
        (Scope::Milestone { .. }, Scope::BoardProject { .. })
        | (
            Scope::BoardProject { .. } | Scope::Initiative { .. },
            Scope::Main | Scope::Initiative { .. },
        ) => true,
        _ => false,
    }
}

fn operator() -> kernel::methods::Caller {
    kernel::methods::Caller::new(kernel::methods::Transport::InProcess)
}

fn get(kernel: &Kernel, t: &TaskRef) -> Option<Value> {
    kernel
        .call(
            operator(),
            "task.get",
            json!({ "project": t.project, "id": t.id }),
        )
        .ok()
}

/// The container of kind `want` the board puts `t` under now (its
/// `parent`, then its `initiatives`). Only read when the person adopts it.
fn on_board(kernel: &Kernel, t: &TaskRef, want: &str) -> Option<TaskRef> {
    let me = get(kernel, t)?;
    let fields = &me["fields"];
    let names = fields["parent"].as_str().into_iter().chain(
        fields["initiatives"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str),
    );
    names
        .filter_map(|n| {
            let found = kernel
                .call(
                    operator(),
                    "task.ref",
                    json!({ "project": t.project, "text": n }),
                )
                .ok()?;
            serde_json::from_value::<TaskRef>(found["found"].clone()).ok()
        })
        .find(|r| get(kernel, r).is_some_and(|v| v["fields"]["kind"] == want))
}

/// What the board says is above `scope` now.
pub fn board_says(kernel: &Kernel, scope: &Scope) -> Scope {
    let found = match scope {
        Scope::Milestone { task } => {
            on_board(kernel, task, "project").map(|t| Scope::BoardProject { task: t })
        }
        Scope::BoardProject { task } | Scope::Initiative { task } => {
            on_board(kernel, task, "initiative").map(|t| Scope::Initiative { task: t })
        }
        Scope::Main | Scope::Workspace { .. } => None,
    };
    found.unwrap_or_else(|| fallback(scope))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ChainParams {
    /// The board initiative, board project or milestone whose manager it is.
    scope: Scope,
    /// The manager above it. Left out, what the board says now.
    above: Option<Scope>,
}

/// What `overseer.chain` answers.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Chained {
    scope: Scope,
    /// The manager above it, as now recorded.
    above: Scope,
    /// What the board's fields say is above it, for comparison.
    board: Scope,
}

fn chain(ctx: &Ctx<'_>, p: &ChainParams) -> Result<Chained, RpcError> {
    let scope = scope::resolve(ctx.kernel, ctx.caller, &p.scope)?;
    if scope.container().is_none() {
        return Err(RpcError::invalid_params(
            "Main and workspaces follow the project tree; name a board container",
        ));
    }
    let board = board_says(ctx.kernel, &scope);
    let above = match &p.above {
        Some(a) => scope::resolve(ctx.kernel, ctx.caller, a)?,
        None => board.clone(),
    };
    if !fits(&scope, &above) {
        return Err(RpcError::invalid_params(format!(
            "a {} answers to a manager one level up its chain, not a {}",
            scope.level_word(),
            above.level_word()
        )));
    }
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT OR REPLACE INTO overseer_chain (scope, above, at_ms) VALUES (?1, ?2, ?3)",
            (key(&scope), key(&above), kernel::now_ms()),
        )?;
        Ok(())
    })?;
    Ok(Chained {
        scope,
        above,
        board,
    })
}

pub fn register(table: &mut MethodTable) {
    table.add_migrations(MIGRATIONS);
    // The person only: the method table's operator access refuses every
    // session (the Overseer's and run agents') and the phone, and no API
    // token's scope lists it.
    table.add(method(
        "overseer.chain",
        "Record who a board container's manager answers to: `above`, or what the board \
         says now. Managers escalate along what is recorded, never along task fields as \
         edited since; with nothing recorded a milestone answers to its workspace, and a \
         board project or initiative to Main. Yours alone to call.",
        |ctx, p: ChainParams| chain(ctx, &p),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str) -> TaskRef {
        TaskRef {
            project: "p-1".into(),
            id: id.into(),
        }
    }

    #[test]
    fn a_manager_answers_only_one_level_up_its_own_chain() {
        let m = Scope::Milestone { task: t("e-m") };
        let bp = Scope::BoardProject { task: t("e-bp") };
        let own = Scope::Workspace {
            project: "p-1".into(),
        };
        let other = Scope::Workspace {
            project: "p-2".into(),
        };
        assert!(fits(&m, &bp) && fits(&m, &own));
        assert!(!fits(&m, &other), "another board's workspace");
        assert!(!fits(&m, &Scope::Milestone { task: t("e-2") }), "sideways");
        assert!(fits(&bp, &Scope::Main));
        assert!(!fits(&bp, &m), "down");
        assert_eq!(fallback(&m), own);
        assert_eq!(fallback(&bp), Scope::Main);
    }
}
