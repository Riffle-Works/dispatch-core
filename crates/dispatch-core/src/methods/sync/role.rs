//! The sync role: which core syncs a project. A core takes it by naming
//! who holds it now, so two cores taking it at once cannot both win.

use home::{Command, Syncer};
use kernel::methods::{MethodTable, event, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::methods::task::board::{Board, applied, cid_or_new, random_hex};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "sync/0001-core-id",
    sql: "CREATE TABLE core_identity (
              id INTEGER PRIMARY KEY CHECK (id = 1),
              core TEXT NOT NULL
          );",
}];

/// This core's own id, minted the first time it is asked for.
pub fn core_id(conn: &Connection) -> Result<String, RpcError> {
    let held: Option<String> = conn
        .query_row("SELECT core FROM core_identity WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(core) = held {
        return Ok(core);
    }
    let core = format!("core-{}{}", random_hex(), random_hex());
    conn.execute(
        "INSERT INTO core_identity (id, core) VALUES (1, ?1)",
        [&core],
    )?;
    Ok(core)
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RoleEvent {
    pub project: String,
    pub syncer: Option<Syncer>,
    pub rev: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Role {
    pub project: String,
    /// The core that syncs the project, if any.
    pub syncer: Option<Syncer>,
    /// This core's id.
    pub this_core: String,
    /// Whether this core is the one.
    pub mine: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RoleParams {
    project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TakeParams {
    project: String,
    /// The core that syncs now, when taking over from it.
    from: Option<String>,
    cid: Option<String>,
}

fn role(board: &Board, ctx: &kernel::methods::Ctx<'_>, key: &str) -> Result<Role, RpcError> {
    let project = Board::project(ctx, key)?;
    let this_core = ctx.kernel.write(|w| core_id(w.conn()))?;
    let syncer = board.read_replica(&project, |log| Ok(log.state().syncer.clone()))?;
    Ok(Role {
        project: project.id,
        mine: syncer.as_ref().is_some_and(|s| s.core == this_core),
        syncer,
        this_core,
    })
}

fn render(v: &serde_json::Value) -> String {
    match v["syncer"]["core"].as_str() {
        Some(core) if v["mine"] == true => format!("This core ({core}) syncs the project."),
        Some(core) => format!("Core {core} syncs the project."),
        None => "No core syncs the project.".into(),
    }
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(MIGRATIONS);
    table.add_event(event::<RoleEvent>(
        "sync.role",
        "The core that syncs a project changed.",
        "Set the project's syncer to `syncer`.",
    ));
    let b = board.clone();
    table.add(
        method(
            "sync.role",
            "Which core syncs this project with Linear or GitHub.",
            move |ctx, p: RoleParams| role(&b, ctx, &p.project),
        )
        .cli_fills(&["project"])
        .render(render),
    );
    let b = board.clone();
    table.add(
        method(
            "sync.take",
            "Make this core the one that syncs the project.\n\nIf another core syncs it, name that \
             core with --from to take over; otherwise the change is refused.",
            move |ctx, p: TakeParams| {
                let project = Board::project(ctx, &p.project)?;
                let me = ctx.kernel.write(|w| core_id(w.conn()))?;
                let command = Command::Syncer {
                    core: Some(me),
                    previous: p.from,
                };
                applied(b.submit(ctx, &project, &cid_or_new(p.cid), &command)?)?;
                role(&b, ctx, &project.id)
            },
        )
        .cli_fills(&["project"])
        .render(render),
    );
    let b = board.clone();
    table.add(
        method(
            "sync.release",
            "Stop this core syncing the project.",
            move |ctx, p: TakeParams| {
                let project = Board::project(ctx, &p.project)?;
                let me = ctx.kernel.write(|w| core_id(w.conn()))?;
                let command = Command::Syncer {
                    core: None,
                    previous: Some(p.from.unwrap_or(me)),
                };
                applied(b.submit(ctx, &project, &cid_or_new(p.cid), &command)?)?;
                role(&b, ctx, &project.id)
            },
        )
        .cli_fills(&["project"])
        .render(render),
    );
}
