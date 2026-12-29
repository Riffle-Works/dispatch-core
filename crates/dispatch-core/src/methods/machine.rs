//! Your other machines: each a saved pipe to the core running there.

use std::sync::Arc;

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::machine_install;
use crate::links::server::Reach;
use crate::links::{Links, Status};

const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "machine/0001-machines",
        sql: "CREATE TABLE machines (
                  name TEXT PRIMARY KEY,
                  command TEXT NOT NULL,
                  added_at_ms INTEGER NOT NULL
              );",
    },
    // A core's own id, made once, so other cores can name it the same way
    // whatever each calls it locally.
    Migration {
        id: "machine/0002-identity",
        sql: "CREATE TABLE identity (key TEXT PRIMARY KEY, value TEXT NOT NULL);
              INSERT INTO identity VALUES ('machine_id', 'm-' || lower(hex(randomblob(6))));",
    },
    // What `cloud add` set it up as (`ssh` or `railway`); null for others.
    Migration {
        id: "machine/0003-cloud",
        sql: "ALTER TABLE machines ADD COLUMN cloud TEXT;",
    },
];

/// This core's machine id.
pub fn machine_id(conn: &rusqlite::Connection) -> Result<String, RpcError> {
    Ok(conn.query_row(
        "SELECT value FROM identity WHERE key = 'machine_id'",
        [],
        |r| r.get(0),
    )?)
}

/// Whether `cloud add` set up the machine named `name`.
pub fn is_cloud(conn: &rusqlite::Connection, name: &str) -> Result<bool, RpcError> {
    let cloud: Option<Option<String>> = conn
        .query_row("SELECT cloud FROM machines WHERE name = ?1", [name], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(cloud.flatten().is_some())
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct WhoAmI {
    /// This core's machine id, the same however other machines name it.
    id: String,
}

/// A machine and how its pipe is doing.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Machine {
    pub name: String,
    /// The program run to reach its core; its stdin and stdout carry the API.
    /// Empty for a server.
    pub command: Vec<String>,
    /// The Dispatch server's address, when the machine is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    pub added_at_ms: i64,
    pub status: Status,
    /// Set for a machine `cloud add` set up: `ssh` or `railway`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AddParams {
    /// What to call it here, such as `box`.
    name: String,
    /// `user@host` (or a host from your SSH config): reached with
    /// `ssh -T <target> dispatch-core connect`.
    target: Option<String>,
    /// Any other program that carries stdin and stdout to the core there,
    /// one word per item. Use instead of `target`.
    command: Option<Vec<String>>,
    /// A Dispatch server's address, such as `https://app.dispatch.foo`,
    /// reached over a WebSocket with the token `server login` keeps. Use
    /// instead of `target`.
    server: Option<String>,
    /// Copy this program to the target first (to `~/.local/bin`), for a
    /// machine that has no dispatch-core yet. Needs `--target`.
    #[serde(default)]
    install: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RemoveParams {
    name: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct MachineList {
    machines: Vec<Machine>,
}

fn check_name(name: &str) -> Result<(), RpcError> {
    crate::cloud::check::safe_component("machine", name)?;
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(
            RpcError::invalid_params(format!("`{name}` is not a machine name"))
                .hint("Use letters, digits, `-`, `_` and `.`."),
        )
    }
}

/// The program that reaches a target over SSH. `-T`: no terminal, so the
/// pipe carries only the protocol.
pub fn ssh_command(target: &str) -> Vec<String> {
    ["ssh", "-T", "--", target, "dispatch-core", "connect"]
        .map(str::to_owned)
        .to_vec()
}

fn render_list(v: &serde_json::Value) -> String {
    let machines = v["machines"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if machines.is_empty() {
        return "No machines. Add one with `dispatch-core machine add <name> --target user@host`."
            .into();
    }
    machines
        .iter()
        .map(|m| {
            let status = &m["status"];
            let why = status["error"]
                .as_str()
                .map(|e| format!(" ({e})"))
                .unwrap_or_default();
            format!(
                "{}  {}{}",
                m["name"].as_str().unwrap_or(""),
                status["state"].as_str().unwrap_or(""),
                why
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Removed {
    removed: String,
}

fn add(ctx: &Ctx<'_>, p: AddParams, links: &Links) -> Result<Machine, RpcError> {
    check_name(&p.name)?;
    if let Some(target) = &p.target {
        crate::cloud::check::host(target)?;
    }
    let reach = match (p.target, p.command, p.server) {
        (Some(target), None, None) if p.install => {
            machine_install::install(&target)?;
            Reach::Command(machine_install::installed_command(&target))
        }
        (Some(target), None, None) => Reach::Command(ssh_command(&target)),
        (None, Some(command), None) if !command.is_empty() => Reach::Command(command),
        (None, None, Some(server)) if !p.install => {
            crate::cloud::check::server_url(&server)?;
            crate::links::server::token_name(&server)?;
            Reach::Server {
                server: server.trim_end_matches('/').to_owned(),
            }
        }
        _ => {
            return Err(RpcError::invalid_params(
                "give exactly one of --target, --command or --server",
            ));
        }
    };
    let at = kernel::now_ms();
    let json = serde_json::to_string(&reach).map_err(|e| RpcError::internal(e.to_string()))?;
    ctx.kernel.write(|w| {
        let taken: Option<String> = w
            .conn()
            .query_row(
                "SELECT name FROM machines WHERE name = ?1",
                [&p.name],
                |r| r.get(0),
            )
            .optional()?;
        if taken.is_some() {
            return Err(RpcError::conflict(format!(
                "a machine is already named `{}`",
                p.name
            )));
        }
        w.conn().execute(
            "INSERT INTO machines (name, command, added_at_ms) VALUES (?1, ?2, ?3)",
            (&p.name, json, at),
        )?;
        Ok(())
    })?;
    links.refresh();
    Ok(machine(p.name, &reach, at, links))
}

/// Refuse `name` for a cloud machine when one added by hand has it, so
/// setup stops before it changes anything.
pub fn cloud_name_free(kernel: &kernel::Kernel, name: &str) -> Result<(), RpcError> {
    check_name(name)?;
    let by_hand: Option<Option<String>> = kernel.read(|conn| {
        Ok(conn
            .query_row("SELECT cloud FROM machines WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()?)
    })?;
    match by_hand {
        Some(None) => Err(
            RpcError::conflict(format!("a machine is already named `{name}`"))
                .hint("Pick another --name, or `machine remove` it first."),
        ),
        _ => Ok(()),
    }
}

/// Link a machine `cloud add` set up as `kind`, or point that machine at its
/// new reach. Refused for a machine of the same name added by hand.
pub fn link_cloud(
    kernel: &kernel::Kernel,
    links: &Links,
    name: &str,
    reach: &Reach,
    kind: &str,
) -> Result<Machine, RpcError> {
    check_name(name)?;
    let json = serde_json::to_string(reach).map_err(|e| RpcError::internal(e.to_string()))?;
    let at = kernel.write(|w| {
        let had: Option<(Option<String>, i64)> = w
            .conn()
            .query_row(
                "SELECT cloud, added_at_ms FROM machines WHERE name = ?1",
                [name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match had {
            Some((None, _)) => Err(RpcError::conflict(format!(
                "a machine is already named `{name}`"
            ))
            .hint("Pick another --name, or `machine remove` it first.")),
            Some((Some(_), at)) => {
                w.conn().execute(
                    "UPDATE machines SET command = ?2, cloud = ?3 WHERE name = ?1",
                    (name, &json, kind),
                )?;
                Ok(at)
            }
            None => {
                let at = kernel::now_ms();
                w.conn().execute(
                    "INSERT INTO machines (name, command, added_at_ms, cloud) VALUES (?1, ?2, ?3, ?4)",
                    (name, &json, at, kind),
                )?;
                Ok(at)
            }
        }
    })?;
    links.refresh();
    let mut m = machine(name.to_owned(), reach, at, links);
    m.cloud = Some(kind.to_owned());
    Ok(m)
}

/// A machine as the API shows it.
fn machine(name: String, reach: &Reach, added_at_ms: i64, links: &Links) -> Machine {
    let (command, server) = match reach {
        Reach::Command(command) => (command.clone(), None),
        Reach::Server { server } => (Vec::new(), Some(server.clone())),
    };
    Machine {
        status: links.status(&name),
        name,
        command,
        server,
        added_at_ms,
        cloud: None,
    }
}

fn list(ctx: &Ctx<'_>, links: &Links) -> Result<MachineList, RpcError> {
    type Row = (String, String, i64, Option<String>);
    let rows: Vec<Row> = ctx.kernel.read(|conn| {
        let mut stmt =
            conn.prepare("SELECT name, command, added_at_ms, cloud FROM machines ORDER BY name")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    })?;
    let machines = rows
        .into_iter()
        .map(|(name, command, added_at_ms, cloud)| {
            let reach = Reach::parse(&command).unwrap_or(Reach::Command(Vec::new()));
            Machine {
                cloud,
                ..machine(name, &reach, added_at_ms, links)
            }
        })
        .collect();
    Ok(MachineList { machines })
}

fn remove(ctx: &Ctx<'_>, p: RemoveParams, links: &Links) -> Result<Removed, RpcError> {
    ctx.kernel.write(|w| {
        let linked: Option<String> = w
            .conn()
            .query_row(
                "SELECT name FROM projects WHERE home_machine = ?1",
                [&p.name],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(project) = linked {
            return Err(RpcError::conflict(format!(
                "project `{project}` has its home on `{}`",
                p.name
            ))
            .hint("Remove that project here first."));
        }
        if w.conn()
            .execute("DELETE FROM machines WHERE name = ?1", [&p.name])?
            == 0
        {
            return Err(RpcError::not_found(format!("no machine `{}`", p.name)));
        }
        Ok(())
    })?;
    links.refresh();
    Ok(Removed { removed: p.name })
}

pub fn register(table: &mut MethodTable, links: &Arc<Links>) {
    table.add_migrations(MIGRATIONS);
    table.add(method(
        "machine.whoami",
        "This core's machine id.",
        |ctx, _: ListParams| {
            Ok(WhoAmI {
                id: ctx.kernel.read(machine_id)?,
            })
        },
    ));
    let l = links.clone();
    table.add(
        method(
            "machine.add",
            "Add one of your other machines, or a Dispatch server.\n\nA core is reached \
             through a pipe: SSH to `--target`, or any `--command` that carries stdin and \
             stdout. A server (`--server <https url>`) is reached over a WebSocket, signed in \
             with the token `server login` keeps.",
            move |ctx, p: AddParams| add(ctx, p, &l),
        )
        .positional(&["name"])
        .render(|v| format!("Added {}.", v["name"].as_str().unwrap_or(""))),
    );
    let l = links.clone();
    table.add(
        method(
            "machine.list",
            "List your machines and whether each is reachable.",
            move |ctx, _: ListParams| list(ctx, &l),
        )
        .render(render_list),
    );
    let l = links.clone();
    table.add(
        method(
            "machine.remove",
            "Forget a machine. Refused while a project's home is on it.",
            move |ctx, p: RemoveParams| remove(ctx, p, &l),
        )
        .positional(&["name"])
        .render(|v| format!("Removed {}.", v["removed"].as_str().unwrap_or(""))),
    );
}
