//! A server's clear line: facts the server saw itself, written in the clear
//! (`line.hello`). A device that spoke or went silent is recorded for each
//! team the server hosts, as `team devices` shows; a removed member's or a
//! signed-out device's key devices are removed from the team with the usual
//! `team.remove`, which starts a new key epoch without them.

use std::sync::Arc;

use kernel::Kernel;
use kernel::methods::{Caller, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use sequence::Entry;
use serde_json::{Value, json};

use super::pipe::Pipe;
use super::sealed;
use crate::team::store::Secrets;

/// What one fact asks of this core.
#[derive(Debug, PartialEq, Eq)]
pub enum Fact {
    /// Key devices whose account device spoke (`connected`) or went quiet
    /// (`silent`), at the entry's time.
    Presence {
        state: &'static str,
        devices: Vec<String>,
    },
    /// Key devices to remove from the team.
    Remove { devices: Vec<String> },
    /// A fact this core does not know.
    Other,
}

/// Read one entry of the line.
pub fn fact(command: &Value) -> Fact {
    let devices = || -> Vec<String> {
        command["devices"]
            .as_array()
            .map(|d| {
                d.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    match command["kind"].as_str() {
        Some("device.connected") => Fact::Presence {
            state: "connected",
            devices: devices(),
        },
        Some("device.silent") => Fact::Presence {
            state: "silent",
            devices: devices(),
        },
        Some("member.removed" | "device.revoked") => Fact::Remove { devices: devices() },
        _ => Fact::Other,
    }
}

/// The teams `machine` hosts for this core.
fn teams(kernel: &Kernel, machine: &str) -> Result<Vec<String>, RpcError> {
    kernel.read(|conn| {
        let mut stmt = conn.prepare("SELECT id FROM teams WHERE machine = ?1")?;
        let rows = stmt.query_map([machine], |r| r.get(0))?;
        Ok(rows.collect::<Result<Vec<String>, _>>()?)
    })
}

/// Pull the line after `after` and act on each fact, moving `after` on.
pub async fn read(
    kernel: &Arc<Kernel>,
    secrets: &Secrets,
    machine: &str,
    pipe: &mut Pipe,
    after: &mut u64,
) -> Result<(), RpcError> {
    loop {
        let answer = match pipe.call("line.hello", json!({ "after": *after })).await {
            Err(e) if e.kind == ErrorKind::MethodNotFound => return Ok(()),
            other => other?,
        };
        let entries: Vec<Entry> = serde_json::from_value(answer["entries"].clone())
            .map_err(|e| RpcError::internal(format!("the clear line: {e}")))?;
        let Some(last) = entries.last().map(|e| e.n) else {
            return Ok(());
        };
        for entry in &entries {
            if entry.n > *after {
                act(kernel, secrets, machine, pipe, entry).await?;
            }
        }
        *after = last.max(*after);
        if answer["more"] != true {
            return Ok(());
        }
    }
}

async fn act(
    kernel: &Arc<Kernel>,
    secrets: &Secrets,
    machine: &str,
    pipe: &mut Pipe,
    entry: &Entry,
) -> Result<(), RpcError> {
    match fact(&entry.command) {
        Fact::Presence { state, devices } => {
            let teams = teams(kernel, machine)?;
            kernel.write(|w| {
                for team in &teams {
                    for device in &devices {
                        w.conn().execute(
                            "INSERT OR REPLACE INTO team_presence (team, device, state, since_ms)
                         VALUES (?1, ?2, ?3, ?4)",
                            (team, device, state, entry.at_ms),
                        )?;
                    }
                }
                Ok(())
            })
        }
        Fact::Remove { devices } => {
            let me = secrets.device()?.id();
            for team in teams(kernel, machine)? {
                let list = sealed::roster(pipe, &team).await?;
                // Only a device still on the list removes, and never itself.
                if list.device(&me).is_none() {
                    continue;
                }
                let gone: Vec<String> = devices
                    .iter()
                    .filter(|d| **d != me && list.device(d).is_some())
                    .cloned()
                    .collect();
                if !gone.is_empty() {
                    remove(kernel, team, gone);
                }
            }
            Ok(())
        }
        Fact::Other => Ok(()),
    }
}

/// Run `team.remove` for each device, apart from this worker: its calls go
/// back through this same link, which must keep serving to answer them.
fn remove(kernel: &Arc<Kernel>, team: String, devices: Vec<String>) {
    let kernel = kernel.clone();
    tokio::task::spawn_blocking(move || {
        for device in devices {
            let params = json!({ "team": team, "device": device });
            let _ = kernel.call(Caller::new(Transport::InProcess), "team.remove", params);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_fact_is_read() {
        assert_eq!(
            fact(
                &json!({ "kind": "device.silent", "accountDevice": "a", "devices": ["k1"],
                          "lastSeenMs": 3 })
            ),
            Fact::Presence {
                state: "silent",
                devices: vec!["k1".into()]
            }
        );
        assert_eq!(
            fact(&json!({ "kind": "device.connected", "accountDevice": "a", "devices": [] })),
            Fact::Presence {
                state: "connected",
                devices: vec![]
            }
        );
        for kind in ["member.removed", "device.revoked"] {
            assert_eq!(
                fact(&json!({ "kind": kind, "devices": ["k1", "k2"] })),
                Fact::Remove {
                    devices: vec!["k1".into(), "k2".into()]
                }
            );
        }
        assert_eq!(fact(&json!({ "kind": "lead.named" })), Fact::Other);
    }
}
