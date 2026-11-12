//! Your other machines: each a saved pipe to the core running there.

use std::sync::Arc;

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
];

/// This core's machine id.
pub fn machine_id(conn: &rusqlite::Connection) -> Result<String, RpcError> {
    Ok(conn.query_row(
        "SELECT value FROM identity WHERE key = 'machine_id'",
        [],
        |r| r.get(0),
    )?)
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
    pub command: Vec<String>,
    pub added_at_ms: i64,
    pub status: Status,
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
    ["ssh", "-T", target, "dispatch-core", "connect"]
        .map(str::to_owned)
        .to_vec()
}

/// Where `--install` puts the program, relative to the remote home.
const INSTALLED: &str = ".local/bin/dispatch-core";

/// The pipe to a machine where `--install` put the program.
fn installed_command(target: &str) -> Vec<String> {
    ["ssh", "-T", target, INSTALLED, "connect"]
        .map(str::to_owned)
        .to_vec()
}

/// What `uname -sm` prints on a machine that can run this build.
fn this_platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "Darwin",
        "linux" => "Linux",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" if os == "Darwin" => "arm64",
        other => other,
    };
    format!("{os} {arch}")
}

/// The commands that copy this program to `target`, in order.
fn install_steps(target: &str, exe: &str) -> Vec<Vec<String>> {
    vec![
        ["ssh", "-T", target, "mkdir", "-p", ".local/bin"]
            .map(str::to_owned)
            .to_vec(),
        vec![
            "scp".into(),
            "-q".into(),
            exe.to_owned(),
            format!("{target}:{INSTALLED}"),
        ],
    ]
}

fn run(argv: &[String]) -> Result<String, RpcError> {
    let out = crate::links::blocking(|| {
        std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
    })
    .map_err(|e| RpcError::internal(format!("run `{}`: {e}", argv[0])))?;
    if !out.status.success() {
        return Err(RpcError::new(
            kernel::rpc::ErrorKind::Unavailable,
            format!(
                "`{}` failed: {}",
                argv.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Copy this program to `target`, after checking it can run there.
fn install(target: &str) -> Result<(), RpcError> {
    let uname = run(&["ssh", "-T", target, "uname", "-sm"].map(str::to_owned))?;
    if uname != this_platform() {
        return Err(RpcError::conflict(format!(
            "`{target}` is {uname}; this program is built for {}",
            this_platform()
        ))
        .hint("Install a dispatch-core release for that machine there instead."));
    }
    let exe = std::env::current_exe().map_err(|e| RpcError::internal(e.to_string()))?;
    for step in install_steps(target, &exe.to_string_lossy()) {
        run(&step)?;
    }
    Ok(())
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
    let command = match (p.target, p.command) {
        (Some(target), None) if p.install => {
            install(&target)?;
            installed_command(&target)
        }
        (Some(target), None) => ssh_command(&target),
        (None, Some(command)) if !command.is_empty() => command,
        _ => {
            return Err(RpcError::invalid_params(
                "give exactly one of --target or --command",
            ));
        }
    };
    let at = kernel::now_ms();
    let json = serde_json::to_string(&command).map_err(|e| RpcError::internal(e.to_string()))?;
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
    Ok(Machine {
        status: links.status(&p.name),
        name: p.name,
        command,
        added_at_ms: at,
    })
}

fn list(ctx: &Ctx<'_>, links: &Links) -> Result<MachineList, RpcError> {
    let rows: Vec<(String, String, i64)> = ctx.kernel.read(|conn| {
        let mut stmt =
            conn.prepare("SELECT name, command, added_at_ms FROM machines ORDER BY name")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    })?;
    let machines = rows
        .into_iter()
        .map(|(name, command, added_at_ms)| Machine {
            status: links.status(&name),
            command: serde_json::from_str(&command).unwrap_or_default(),
            name,
            added_at_ms,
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
            "Add one of your other machines.\n\nIts core is reached through a pipe: SSH to \
             `--target`, or any `--command` that carries stdin and stdout.",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_copies_to_the_users_bin_and_the_pipe_runs_it_there() {
        let steps = install_steps("me@box", "/opt/dispatch-core");
        assert_eq!(
            steps[0],
            ["ssh", "-T", "me@box", "mkdir", "-p", ".local/bin"]
        );
        assert_eq!(
            steps[1],
            [
                "scp",
                "-q",
                "/opt/dispatch-core",
                "me@box:.local/bin/dispatch-core"
            ]
        );
        assert_eq!(
            installed_command("me@box"),
            ["ssh", "-T", "me@box", ".local/bin/dispatch-core", "connect"]
        );
    }

    #[test]
    fn this_platform_reads_like_uname() {
        let p = this_platform();
        assert!(p.starts_with("Darwin ") || p.starts_with("Linux "), "{p}");
    }
}
