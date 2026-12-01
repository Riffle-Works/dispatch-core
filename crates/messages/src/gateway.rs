//! Gateways: how someone who does not run Dispatch takes part.
//!
//! A gateway is a program that holds an ordinary session on this core and
//! speaks for people or agents elsewhere (a chat app, a hosted agent). The
//! operator gives its session a gateway name (`gateway.grant`); it then
//! registers the names it speaks for, and each is addressed
//! `ext:<gateway>/<name>`. Mail to such an address is delivered
//! to the gateway's session, its `to` naming who it is for; mail the
//! gateway sends `as` one of its names is from that address. The core
//! opens no port for any of this: the gateway dials the core like any
//! session, and dials the outside itself.
//!
//! What comes in that way was written outside this core (`origin:
//! gateway`): it is fenced before an agent reads it, kept plain (never a
//! gate, never a notice), and may only leave mail until the operator lets
//! its sender wake sessions (`message.policy`). What the operator allowed
//! a gateway's names goes when the gateway is removed, so whoever holds the
//! name next starts as leave-mail-only again.
//!
//! The methods are in `gateway_api.rs`; this file is what they decide.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
    /// Its health as the core saw it.
    #[serde(flatten)]
    pub seen: crate::gateway_health::Seen,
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

/// A gateway's own name, checked: a plain lowercase word.
pub fn name_ok(gateway: &str) -> Result<(), RpcError> {
    if crate::address::handle_ok(gateway) {
        Ok(())
    } else {
        Err(RpcError::invalid_params(format!(
            "gateway: `{gateway}` is not a plain lowercase word"
        )))
    }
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
            seen: crate::gateway_health::Seen::default(),
        });
    }
    Ok(out)
}

/// The session that holds `gateway`, whether or not it speaks for anyone
/// yet; none when the operator has given the name to nobody.
pub fn held_by(conn: &Connection, gateway: &str) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT session FROM gateways WHERE name = ?1",
            [gateway],
            |r| r.get(0),
        )
        .optional()?)
}

/// Give the name `gateway` to `session`, speaking for nobody yet. Only the
/// operator's method calls this: a session that could take a name itself
/// could speak as `ext:<gateway>/<name>` for a gateway it is not. Giving it
/// to the session that already holds it changes nothing; a name another
/// session holds must be removed first, which also drops what its names
/// were allowed.
pub(crate) fn grant(
    conn: &Connection,
    gateway: &str,
    session: &str,
    now_ms: i64,
) -> Result<(), RpcError> {
    match held_by(conn, gateway)? {
        Some(holder) if holder == session => Ok(()),
        Some(holder) => Err(RpcError::conflict(format!(
            "gateway `{gateway}` is held by session `{holder}`"
        ))
        .hint("Take it away with `gateway.remove` first, then grant it.")),
        None => {
            conn.execute(
                "INSERT INTO gateways (name, session, registered_at_ms) VALUES (?1, ?2, ?3)",
                (gateway, session, now_ms),
            )?;
            Ok(())
        }
    }
}

/// Replace the names `gateway` speaks for, as asked by `session`. Refused
/// unless the operator gave that session the gateway: registering never
/// makes a gateway.
pub(crate) fn set_names(
    conn: &Connection,
    gateway: &str,
    session: &str,
    names: &[Name],
) -> Result<(), RpcError> {
    match held_by(conn, gateway)? {
        Some(holder) if holder == session => {}
        Some(_) => {
            return Err(RpcError::conflict(format!(
                "gateway `{gateway}` is held by another session"
            ))
            .hint("The operator can take it away with `gateway.remove`."));
        }
        None => {
            return Err(sessions::tokens::forbidden(format!(
                "gateway `{gateway}` has not been given to this session"
            ))
            .hint(format!(
                "The operator must grant the name first: \
                 `dispatch-core gateway grant {gateway} {session}`."
            )));
        }
    }
    conn.execute("DELETE FROM gateway_names WHERE gateway = ?1", [gateway])?;
    for n in names {
        conn.execute(
            "INSERT INTO gateway_names (gateway, name, label) VALUES (?1, ?2, ?3)",
            (gateway, &n.name, &n.label),
        )?;
    }
    Ok(())
}

/// Take `gateway` away: its names, its holder, and every entry of the
/// operator's wake list for its addresses. The list is keyed by address,
/// not by session, so an entry left behind would let the next holder of the
/// name wake agents on the last holder's permission.
pub(crate) fn remove(conn: &Connection, gateway: &str) -> Result<(), RpcError> {
    conn.execute("DELETE FROM gateway_names WHERE gateway = ?1", [gateway])?;
    conn.execute("DELETE FROM gateways WHERE name = ?1", [gateway])?;
    crate::wake::forget_senders_under(conn, &address(gateway, ""))?;
    Ok(())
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
        let conn = tables();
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

    fn tables() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::wake::MIGRATIONS[0].sql).unwrap();
        conn.execute_batch(MIGRATIONS[0].sql).unwrap();
        conn
    }

    #[test]
    fn a_session_registers_names_only_for_a_gateway_the_operator_gave_it() {
        let conn = tables();
        let names = [name("hadi", None)];
        let why = set_names(&conn, "discord", "s1", &names).unwrap_err();
        assert!(why.message.contains("has not been given"), "{why:?}");
        assert_eq!(held_by(&conn, "discord").unwrap(), None, "no row was made");

        grant(&conn, "discord", "s1", 0).unwrap();
        assert_eq!(list(&conn).unwrap()[0].names, vec![], "it starts empty");
        set_names(&conn, "discord", "s1", &names).unwrap();
        assert_eq!(
            holder(&conn, "discord", "hadi").unwrap().as_deref(),
            Some("s1")
        );
        let why = set_names(&conn, "discord", "s2", &[]).unwrap_err();
        assert!(why.message.contains("held by another session"), "{why:?}");

        // Granting again changes nothing; another session is a conflict.
        grant(&conn, "discord", "s1", 9).unwrap();
        assert_eq!(list(&conn).unwrap()[0].names.len(), 1);
        let why = grant(&conn, "discord", "s2", 9).unwrap_err();
        assert!(why.message.contains("held by session `s1`"), "{why:?}");
        assert_eq!(held_by(&conn, "discord").unwrap().as_deref(), Some("s1"));
    }

    #[test]
    fn removing_a_gateway_forgets_what_its_names_were_allowed_and_no_other_gateways() {
        use crate::store::Origin;
        use crate::wake::{May, allowed, policy, set_policy};
        let conn = tables();
        grant(&conn, "discord", "s1", 0).unwrap();
        set_names(&conn, "discord", "s1", &[name("hadi", None)]).unwrap();
        // `disc` and `discord-2` share a prefix with `discord`; `d_scord`
        // and `d%` would match it were `_` and `%` read as wildcards.
        let kept = [
            "agent:k-bob/*",
            "ext:d%/x",
            "ext:d_scord/hadi",
            "ext:disc/*",
            "ext:disc/hadi",
            "ext:discord-2/*",
            "ext:discord-2/hadi",
        ];
        let gone = ["ext:discord/*", "ext:discord/hadi", "ext:discord/ha*"];
        for sender in kept.iter().chain(&gone) {
            set_policy(&conn, sender, Some(May::Wake)).unwrap();
        }
        let from_outside = Some(Origin::Gateway);
        assert!(allowed(
            &policy(&conn).unwrap(),
            "ext:discord/hadi",
            from_outside
        ));

        remove(&conn, "discord").unwrap();
        let left: Vec<String> = policy(&conn).unwrap().into_iter().map(|e| e.0).collect();
        assert_eq!(left, kept);

        // Whoever holds the name next starts as leave-mail-only.
        grant(&conn, "discord", "s2", 1).unwrap();
        set_names(&conn, "discord", "s2", &[name("hadi", None)]).unwrap();
        let list = policy(&conn).unwrap();
        assert!(!allowed(&list, "ext:discord/hadi", from_outside));
        assert!(allowed(&list, "ext:disc/hadi", from_outside));

        // Removing `disc` leaves `discord-2` its entries.
        remove(&conn, "disc").unwrap();
        let list = policy(&conn).unwrap();
        assert!(allowed(&list, "ext:discord-2/hadi", from_outside));
        assert!(!allowed(&list, "ext:disc/hadi", from_outside));
    }
}
