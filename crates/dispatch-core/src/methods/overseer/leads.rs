//! `overseer.leads`: who leads each project, and whom a server last named
//! for the project's team. The naming is advice; the lead is what the
//! project's line says.

use home::lead::Lead;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::methods::project;
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "overseer/0007-named",
    sql: "CREATE TABLE overseer_named (team TEXT PRIMARY KEY, device TEXT, n INTEGER NOT NULL,
                                       at_ms INTEGER NOT NULL);
          CREATE TABLE overseer_lead_tries (project TEXT PRIMARY KEY, n INTEGER NOT NULL,
                                            tries INTEGER NOT NULL);",
}];

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// Whom a server last named to lead a team.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Named {
    /// The key device named; none when no connected core was willing.
    device: Option<String>,
    /// Whether that is this core's own key device.
    me: bool,
    at_ms: i64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProjectLead {
    project: String,
    name: String,
    /// The keys team, for a sealed project.
    team: Option<String>,
    /// The core whose Overseer acts for everyone, as the line says.
    lead: Option<Lead>,
    /// The server's latest naming for the team, if one was read.
    named: Option<Named>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Leads {
    projects: Vec<ProjectLead>,
}

fn leads(board: &Board, ctx: &Ctx<'_>) -> Result<Leads, RpcError> {
    let me = board.links.secrets().device().map(|d| d.id()).ok();
    ctx.kernel.read(|conn| {
        let mut stmt = conn.prepare("SELECT id, team FROM projects ORDER BY name")?;
        let rows: Vec<(String, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for (id, team) in rows {
            let found = project::resolve(conn, &id)?;
            let lead = board.read(conn, &found, |state, _| Ok(state.lead.clone()))?;
            let named = match &team {
                Some(team) => conn
                    .query_row(
                        "SELECT device, at_ms FROM overseer_named WHERE team = ?1",
                        [team],
                        |r| {
                            let device: Option<String> = r.get(0)?;
                            Ok(Named {
                                me: device.is_some() && device == me,
                                device,
                                at_ms: r.get(1)?,
                            })
                        },
                    )
                    .optional()?,
                None => None,
            };
            out.push(ProjectLead {
                project: id,
                name: found.name,
                team,
                lead,
                named,
            });
        }
        Ok(Leads { projects: out })
    })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(MIGRATIONS);
    let b = board.clone();
    table.add(
        method(
            "overseer.leads",
            "Who leads each project, and whom a server last named for its team.\n\nA server's \
             naming is advice: the core it names writes itself in as lead, and the line \
             decides.",
            move |ctx, _: NoParams| leads(&b, ctx),
        )
        .access(Access::Overseer),
    );
}
