//! A server's clear line: facts the server saw itself, written in the clear
//! (`line.hello`). Each fact applies only to the keys team it names, and
//! only when this core holds that team on this server; a fact naming no
//! team is passed over. A device that spoke or went silent is recorded, as
//! `team devices` shows. A member's removal or a device's sign-out never
//! changes the signed list by itself: it becomes a departure the operator
//! decides (`team depart`). The server's naming of a team's lead
//! (`lead.named`) is recorded as advice; `lead` decides whether this core
//! claims it. The cursor moves past a fact only in the same write that
//! records it.

use kernel::Kernel;
use kernel::rpc::{ErrorKind, RpcError};
use sequence::Entry;
use serde_json::{Value, json};

use super::pipe::Pipe;
use super::roster::roster;
use crate::team::departure::{Departure, notice, settle};
use crate::team::store::Secrets;

/// What one fact asks of this core.
#[derive(Debug, PartialEq, Eq)]
pub enum Fact {
    /// Key devices whose account device spoke (`connected`) or went quiet
    /// (`silent`), at the entry's time.
    Presence {
        team: String,
        state: &'static str,
        devices: Vec<String>,
    },
    /// Key devices the server says left (`why` is the fact's kind).
    Departed {
        team: String,
        why: String,
        devices: Vec<String>,
    },
    /// The server named the key device whose core should lead the team
    /// (none when no connected core is willing).
    LeadNamed {
        team: String,
        device: Option<String>,
    },
    /// A fact this core does not act on: unknown, or naming no team.
    Other,
}

/// Read one entry of the line.
pub fn fact(command: &Value) -> Fact {
    let Some(team) = command["team"].as_str().map(str::to_owned) else {
        return Fact::Other;
    };
    let devices: Vec<String> = command["devices"]
        .as_array()
        .map(|d| {
            d.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    match command["kind"].as_str() {
        Some("device.connected") => Fact::Presence {
            team,
            state: "connected",
            devices,
        },
        Some("device.silent") => Fact::Presence {
            team,
            state: "silent",
            devices,
        },
        Some(why @ ("member.removed" | "device.revoked")) => Fact::Departed {
            team,
            why: why.to_owned(),
            devices,
        },
        Some("lead.named") => Fact::LeadNamed {
            team,
            device: command["device"].as_str().map(str::to_owned),
        },
        _ => Fact::Other,
    }
}

/// Whether this core holds `team` on `machine`.
fn holds(kernel: &Kernel, machine: &str, team: &str) -> Result<bool, RpcError> {
    kernel.read(|conn| {
        Ok(conn
            .query_row(
                "SELECT 1 FROM teams WHERE id = ?1 AND machine = ?2",
                [team, machine],
                |_| Ok(()),
            )
            .is_ok())
    })
}

fn cursor(kernel: &Kernel, machine: &str) -> Result<u64, RpcError> {
    kernel.read(|conn| {
        let after: Option<i64> = conn
            .query_row(
                "SELECT after FROM server_line WHERE machine = ?1",
                [machine],
                |r| r.get(0),
            )
            .ok();
        Ok(after.and_then(|a| u64::try_from(a).ok()).unwrap_or(0))
    })
}

fn advance(w: &mut kernel::Write<'_>, machine: &str, n: u64) -> Result<(), RpcError> {
    w.conn().execute(
        "INSERT OR REPLACE INTO server_line (machine, after) VALUES (?1, ?2)",
        (machine, i64::try_from(n).unwrap_or(i64::MAX)),
    )?;
    Ok(())
}

/// Pull the line after where this core left it and act on each fact.
pub async fn read(
    kernel: &Kernel,
    secrets: &Secrets,
    machine: &str,
    pipe: &mut Pipe,
) -> Result<(), RpcError> {
    loop {
        let after = cursor(kernel, machine)?;
        let answer = match pipe.call("line.hello", json!({ "after": after })).await {
            Err(e) if e.kind == ErrorKind::MethodNotFound => return Ok(()),
            other => other?,
        };
        let entries: Vec<Entry> = serde_json::from_value(answer["entries"].clone())
            .map_err(|e| RpcError::internal(format!("the clear line: {e}")))?;
        let entries: Vec<&Entry> = entries.iter().filter(|e| e.n > after).collect();
        if entries.is_empty() {
            return Ok(());
        }
        for entry in entries {
            act(kernel, secrets, machine, pipe, entry).await?;
        }
        if answer["more"] != true {
            return Ok(());
        }
    }
}

/// Act on one fact and move the cursor past it, in one write.
async fn act(
    kernel: &Kernel,
    secrets: &Secrets,
    machine: &str,
    pipe: &mut Pipe,
    entry: &Entry,
) -> Result<(), RpcError> {
    match fact(&entry.command) {
        Fact::Presence {
            team,
            state,
            devices,
        } if holds(kernel, machine, &team)? => kernel.write(|w| {
            for device in &devices {
                w.conn().execute(
                    "INSERT OR REPLACE INTO team_presence (team, device, state, since_ms)
                     VALUES (?1, ?2, ?3, ?4)",
                    (&team, device, state, entry.at_ms),
                )?;
                if state == "connected" {
                    settle(w, &team, device, "returned")?;
                }
            }
            advance(w, machine, entry.n)
        }),
        Fact::LeadNamed { team, device } if holds(kernel, machine, &team)? => kernel.write(|w| {
            super::lead::record(w, &team, device.as_deref(), entry.n, entry.at_ms)?;
            advance(w, machine, entry.n)
        }),
        Fact::Departed { team, why, devices } if holds(kernel, machine, &team)? => {
            let list = roster(pipe, &team).await?;
            let me = secrets.device()?.id();
            // Only a device still on the list asks, and never about itself.
            let asked: Vec<Departure> = if list.device(&me).is_some() {
                devices
                    .iter()
                    .filter(|d| **d != me)
                    .filter_map(|d| list.device(d))
                    .map(|d| Departure {
                        team: team.clone(),
                        device: d.id.clone(),
                        name: d.name.clone(),
                        why: why.clone(),
                        at_ms: entry.at_ms,
                        state: "asked".into(),
                    })
                    .collect()
            } else {
                Vec::new()
            };
            kernel.write(|w| {
                for d in &asked {
                    notice(w, d)?;
                }
                // A device signed out is connected no more.
                for device in &devices {
                    w.conn().execute(
                        "INSERT OR REPLACE INTO team_presence (team, device, state, since_ms)
                         VALUES (?1, ?2, 'silent', ?3)",
                        (&team, device, entry.at_ms),
                    )?;
                }
                advance(w, machine, entry.n)
            })
        }
        _ => kernel.write(|w| advance(w, machine, entry.n)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_fact_is_read_for_the_team_it_names() {
        assert_eq!(
            fact(
                &json!({ "kind": "device.silent", "team": "tm-a", "accountDevice": "a",
                          "devices": ["k1"], "lastSeenMs": 3 })
            ),
            Fact::Presence {
                team: "tm-a".into(),
                state: "silent",
                devices: vec!["k1".into()]
            }
        );
        assert_eq!(
            fact(&json!({ "kind": "device.connected", "team": "tm-a", "devices": [] })),
            Fact::Presence {
                team: "tm-a".into(),
                state: "connected",
                devices: vec![]
            }
        );
        for kind in ["member.removed", "device.revoked"] {
            assert_eq!(
                fact(&json!({ "kind": kind, "team": "tm-a", "devices": ["k1", "k2"] })),
                Fact::Departed {
                    team: "tm-a".into(),
                    why: kind.into(),
                    devices: vec!["k1".into(), "k2".into()]
                }
            );
        }
        assert_eq!(
            fact(&json!({ "kind": "member.removed", "devices": ["k1"] })),
            Fact::Other,
            "a fact naming no team is passed over"
        );
        assert_eq!(
            fact(
                &json!({ "kind": "lead.named", "team": "tm-a", "device": "k1",
                          "previous": null })
            ),
            Fact::LeadNamed {
                team: "tm-a".into(),
                device: Some("k1".into())
            }
        );
        assert_eq!(
            fact(&json!({ "kind": "lead.named", "team": "tm-a", "device": null })),
            Fact::LeadNamed {
                team: "tm-a".into(),
                device: None
            }
        );
        assert_eq!(
            fact(&json!({ "kind": "lead.named", "device": "k1" })),
            Fact::Other,
            "a naming for no team is passed over"
        );
    }
}
