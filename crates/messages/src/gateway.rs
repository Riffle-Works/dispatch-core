//! Gateways: how someone who does not run Dispatch takes part.
//!
//! A gateway is a program that holds an ordinary session on this core and
//! speaks for people or agents elsewhere (a chat app, a hosted agent). It
//! registers a name for itself and the names it speaks for; each is then
//! addressed `ext:<gateway>/<name>`. Mail to such an address is delivered
//! to the gateway's session, its `to` naming who it is for; mail the
//! gateway sends `as` one of its names is from that address. The core
//! opens no port for any of this: the gateway dials the core like any
//! session, and dials the outside itself.
//!
//! What comes in that way was written outside this core (`origin:
//! gateway`): it is fenced before an agent reads it, kept plain (never a
//! gate, never a notice), and may only leave mail until the operator lets
//! its sender wake sessions (`message.policy`).

use std::sync::Arc;

use kernel::methods::{Access, MethodTable, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::mail::Mail;

pub const MIGRATIONS: &[Migration] = &[Migration {
    // Each gateway and the session that holds it, and the names it speaks
    // for.
    id: "messages/0007-gateways",
    sql: "CREATE TABLE gateways (
              name TEXT PRIMARY KEY,
              session TEXT NOT NULL,
              registered_at_ms INTEGER NOT NULL
          );
          CREATE TABLE gateway_names (
              gateway TEXT NOT NULL REFERENCES gateways (name),
              name TEXT NOT NULL,
              label TEXT,
              PRIMARY KEY (gateway, name)
          );",
}];

/// The most names one gateway speaks for.
pub const MAX_NAMES: usize = 500;
const MAX_LABEL_CHARS: usize = 200;

/// One name a gateway speaks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Name {
    /// The name, as it stands in `ext:<gateway>/<name>`: lowercase letters,
    /// digits, `.`, `_` and `-`.
    pub name: String,
    /// One line on who or what this is, for people and agents choosing
    /// whom to write to.
    pub label: Option<String>,
}

/// A gateway as `gateway.list` shows it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Gateway {
    pub name: String,
    /// The session that holds it: mail for its names is delivered there.
    pub session: String,
    pub names: Vec<Reach>,
}

/// One address a gateway makes reachable.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Reach {
    /// `ext:<gateway>/<name>`.
    pub address: String,
    pub name: String,
    /// The gateway's own words about who this is: theirs, not checked.
    pub label: Option<String>,
}

/// The address a gateway's name has.
pub fn address(gateway: &str, name: &str) -> String {
    format!("ext:{gateway}/{name}")
}

/// The names a gateway may register, checked and cleaned: plain words,
/// each once, labels one line of at most 200 characters.
pub fn checked(names: Vec<Name>) -> Result<Vec<Name>, RpcError> {
    if names.len() > MAX_NAMES {
        return Err(RpcError::invalid_params(format!(
            "names: at most {MAX_NAMES}"
        )));
    }
    let mut out: Vec<Name> = Vec::new();
    for n in names {
        if !crate::address::handle_ok(&n.name) {
            return Err(RpcError::invalid_params(format!(
                "names: `{}` is not a plain lowercase word",
                n.name
            )));
        }
        if out.iter().any(|o| o.name == n.name) {
            return Err(RpcError::invalid_params(format!(
                "names: `{}` twice",
                n.name
            )));
        }
        let label = n
            .label
            .map(|l| {
                crate::fence::clean(&l)
                    .replace(['\n', '\t'], " ")
                    .chars()
                    .take(MAX_LABEL_CHARS)
                    .collect::<String>()
            })
            .filter(|l| !l.trim().is_empty());
        out.push(Name {
            name: n.name,
            label,
        });
    }
    Ok(out)
}

/// The session that holds `gateway`, when it speaks for `name`.
pub fn holder(conn: &Connection, gateway: &str, name: &str) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT g.session FROM gateways g JOIN gateway_names n ON n.gateway = g.name
             WHERE g.name = ?1 AND n.name = ?2",
            (gateway, name),
            |r| r.get(0),
        )
        .optional()?)
}

/// Every gateway, by name, with the names it speaks for.
pub fn list(conn: &Connection) -> Result<Vec<Gateway>, RpcError> {
    let mut stmt = conn.prepare("SELECT name, session FROM gateways ORDER BY name")?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for (name, session) in rows {
        let mut stmt =
            conn.prepare("SELECT name, label FROM gateway_names WHERE gateway = ?1 ORDER BY name")?;
        let names = stmt
            .query_map([&name], |r| {
                let n: String = r.get(0)?;
                Ok(Reach {
                    address: address(&name, &n),
                    name: n,
                    label: r.get(1)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        out.push(Gateway {
            name,
            session,
            names,
        });
    }
    Ok(out)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RegisterParams {
    /// The gateway's own name, as it stands in `ext:<gateway>/<name>`.
    gateway: String,
    /// Everyone it speaks for now: the whole list, replacing the last.
    names: Vec<Name>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RemoveParams {
    /// The gateway to take away, with its names.
    gateway: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Gateways {
    gateways: Vec<Gateway>,
}

fn remove(conn: &Connection, gateway: &str) -> Result<(), RpcError> {
    conn.execute("DELETE FROM gateway_names WHERE gateway = ?1", [gateway])?;
    conn.execute("DELETE FROM gateways WHERE name = ?1", [gateway])?;
    Ok(())
}

pub(crate) fn register(table: &mut MethodTable, mail: &Arc<Mail>) {
    table.add_migrations(MIGRATIONS);
    let registering = mail.clone();
    table.add(
        method(
            "gateway.register",
            "Register the calling session as a gateway and say who it speaks for.\n\n\
             A gateway is a program holding a session here that speaks for people or \
             agents elsewhere. Each name it gives is then addressed \
             `ext:<gateway>/<name>`: mail to it is delivered to the gateway's session \
             (read it with `message.inbox`, which can hold until mail comes), its `to` \
             naming who it is for, and the gateway sends or replies with `as` set to \
             the name speaking. `names` is the whole list each time. A gateway's name \
             belongs to the session that registered it; join with the same key to keep \
             it across restarts. Words that come in this way are fenced before an \
             agent reads them and wake nobody until the operator allows it \
             (`message.policy`).",
            move |ctx, p: RegisterParams| {
                ctx.kernel.write(|w| {
                    let sender = registering.sender(w.conn(), ctx.caller)?;
                    let Some(session) = &sender.session else {
                        return Err(RpcError::invalid_params(
                            "a gateway is a session: join one (`session.join`) and register as it",
                        ));
                    };
                    if !crate::address::handle_ok(&p.gateway) {
                        return Err(RpcError::invalid_params(format!(
                            "gateway: `{}` is not a plain lowercase word",
                            p.gateway
                        )));
                    }
                    let names = checked(p.names)?;
                    let held: Option<String> = w
                        .conn()
                        .query_row(
                            "SELECT session FROM gateways WHERE name = ?1",
                            [&p.gateway],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if held.as_ref().is_some_and(|h| *h != session.id) {
                        return Err(RpcError::conflict(format!(
                            "gateway `{}` is held by another session",
                            p.gateway
                        ))
                        .hint("The operator can take it away with `gateway.remove`."));
                    }
                    w.conn().execute(
                        "INSERT OR IGNORE INTO gateways (name, session, registered_at_ms)
                         VALUES (?1, ?2, ?3)",
                        (&p.gateway, &session.id, kernel::now_ms()),
                    )?;
                    w.conn()
                        .execute("DELETE FROM gateway_names WHERE gateway = ?1", [&p.gateway])?;
                    for n in &names {
                        w.conn().execute(
                            "INSERT INTO gateway_names (gateway, name, label) VALUES (?1, ?2, ?3)",
                            (&p.gateway, &n.name, &n.label),
                        )?;
                    }
                    let all = list(w.conn())?;
                    all.into_iter()
                        .find(|g| g.name == p.gateway)
                        .ok_or_else(|| RpcError::internal("the gateway just registered is gone"))
                })
            },
        )
        .access(Access::Session),
    );
    table.add(
        method(
            "gateway.list",
            "List the gateways here and everyone each speaks for.",
            move |ctx, _: NoParams| ctx.kernel.read(|c| Ok(Gateways { gateways: list(c)? })),
        )
        .access(Access::Session),
    );
    table.add(
        method(
            "gateway.remove",
            "Take a gateway away, with its names. Mail to them is refused from then on; \
             what was already delivered stays where it is.",
            move |ctx, p: RemoveParams| {
                ctx.kernel.write(|w| {
                    remove(w.conn(), &p.gateway)?;
                    Ok(Gateways {
                        gateways: list(w.conn())?,
                    })
                })
            },
        )
        .positional(&["gateway"]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(name: &str, label: Option<&str>) -> Name {
        Name {
            name: name.into(),
            label: label.map(str::to_owned),
        }
    }

    #[test]
    fn a_gateways_names_are_plain_words_once_each_with_one_clean_line_of_label() {
        let ok = checked(vec![
            name("hadi", Some("Hadi\u{1b} on\nDiscord")),
            name("ci-bot", None),
            name("x", Some("  ")),
        ])
        .unwrap();
        assert_eq!(ok[0].label.as_deref(), Some("Hadi on Discord"));
        assert_eq!(ok[1].label, None);
        assert_eq!(ok[2].label, None, "an empty label is none");
        let long = checked(vec![name("a", Some(&"x".repeat(500)))]).unwrap();
        assert_eq!(long[0].label.as_ref().unwrap().len(), 200);
        for bad in ["", "Hadi", "a b", "a/b", "../x"] {
            assert!(checked(vec![name(bad, None)]).is_err(), "{bad:?}");
        }
        assert!(checked(vec![name("a", None), name("a", None)]).is_err());
        assert_eq!(address("discord", "hadi"), "ext:discord/hadi");
    }

    #[test]
    fn mail_for_a_name_goes_to_the_session_that_holds_its_gateway() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[0].sql).unwrap();
        conn.execute_batch(
            "INSERT INTO gateways VALUES ('discord', 'gateway-1', 0);
             INSERT INTO gateway_names VALUES ('discord', 'hadi', 'Hadi');",
        )
        .unwrap();
        assert_eq!(
            holder(&conn, "discord", "hadi").unwrap().as_deref(),
            Some("gateway-1")
        );
        assert_eq!(holder(&conn, "discord", "nobody").unwrap(), None);
        assert_eq!(holder(&conn, "slack", "hadi").unwrap(), None);
        let all = list(&conn).unwrap();
        assert_eq!(all[0].names[0].address, "ext:discord/hadi");
        remove(&conn, "discord").unwrap();
        assert_eq!(holder(&conn, "discord", "hadi").unwrap(), None);
    }
}
