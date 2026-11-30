//! Wake: whether mail may start a turn of the agent it is for.
//!
//! Starting a turn is the recipient's choice, not the sender's. Each
//! address has a wake setting (nothing, direct mail, or blocking questions
//! only), and the operator keeps a list of senders who may wake sessions
//! here and senders who may only leave mail. `urgent` asks to wake a
//! session whose setting is blocking questions only; it is granted from a
//! small hourly quota per sender. Whoever hosts the agent (the runner, for
//! a run) asks [`due`] what is waiting that may wake it, hands it over as a
//! turn, and marks it [`heard`]. The deciding parts take values.

use kernel::Write;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::address::SYSTEM;
use crate::mail::set_state;
use crate::store::{self, Delivery, DeliveryState, Kind, Message, Origin, Via};
pub use crate::wake_turn::{heard_text, turn_prompt};

pub const MIGRATIONS: &[Migration] = &[Migration {
    // What may wake each address, where its session or the operator said
    // so, and who the operator lets wake sessions here.
    id: "messages/0006-wake",
    sql: "CREATE TABLE mail_wake (address TEXT PRIMARY KEY, wake TEXT NOT NULL);
          CREATE TABLE mail_policy (sender TEXT PRIMARY KEY, may TEXT NOT NULL);",
}];

/// Urgent messages one sender may have granted in an hour.
pub const URGENT_PER_HOUR: usize = 10;

/// What may start a turn of a session's agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Wake {
    /// Nothing: mail waits until the agent next looks.
    Never,
    /// Any mail sent to it directly.
    Direct,
    /// Blocking questions sent to it directly, and granted urgent mail.
    Blocking,
}

/// What a sender may do, by the operator's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum May {
    /// Its mail may wake a session, where the session's setting agrees.
    Wake,
    /// Its mail only waits in the inbox.
    Mail,
}

/// What matters about one delivery for waking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    pub kind: Kind,
    /// Sent to the address itself, not through a channel.
    pub direct: bool,
    pub blocking: bool,
    /// Asked for and granted.
    pub urgent: bool,
}

/// Whether a delivery may start a turn: its sender is allowed, it was sent
/// directly, it is no notice, and the recipient's setting takes it.
pub fn wakes(setting: Wake, allowed: bool, f: Facts) -> bool {
    if !allowed || !f.direct || f.kind == Kind::Notice {
        return false;
    }
    match setting {
        Wake::Never => false,
        Wake::Direct => true,
        Wake::Blocking => f.blocking || f.urgent,
    }
}

/// Whether `from` may wake sessions here. The longest entry of the
/// operator's list that names it decides: its exact address, or a prefix
/// ending in `*` (`ext:discord/*`, `agent:<device>/*`). With no entry,
/// this core's own and teammates may; a gateway's names may only leave
/// mail until the operator lets them.
pub fn allowed(policy: &[(String, May)], from: &str, origin: Option<Origin>) -> bool {
    let named = policy
        .iter()
        .filter(|(entry, _)| match entry.strip_suffix('*') {
            Some(prefix) => from.starts_with(prefix),
            None => entry == from,
        })
        .max_by_key(|(entry, _)| entry.len());
    match named {
        Some((_, may)) => *may == May::Wake,
        None => origin != Some(Origin::Gateway),
    }
}

/// Whether one more urgent message is granted after `granted` this hour.
pub fn urgent_granted(granted: usize) -> bool {
    granted < URGENT_PER_HOUR
}

/// Who shares one urgent quota with `from`, as exact addresses and address
/// prefixes: none for this core's own person and the core itself, who are
/// not limited. Sessions can start sessions, and a core names its own, so
/// the quota is not per address: every session of this core shares one,
/// every sender on one teammate's device (its person too: their core says
/// who that is) shares one, and every name of one gateway shares one.
pub fn urgent_group(from: &str, origin: Option<Origin>) -> Option<(Vec<String>, Vec<String>)> {
    if origin.is_none() && (from.starts_with("human:") || from == SYSTEM) {
        return None;
    }
    let (scheme, rest) = from.split_once(':').unwrap_or(("", from));
    let owner = rest.split_once('/').map_or(rest, |(owner, _)| owner);
    Some(match (origin, scheme) {
        (Some(Origin::Team), _) => (
            vec![format!("human:{owner}")],
            vec![format!("agent:{owner}/")],
        ),
        _ => (Vec::new(), vec![format!("{scheme}:{owner}/")]),
    })
}

/// Whether `urgent` asked by `from` is granted now.
pub(crate) fn grant_urgent(
    conn: &Connection,
    from: &str,
    origin: Option<Origin>,
    now_ms: i64,
) -> Result<bool, RpcError> {
    let Some((exact, prefixes)) = urgent_group(from, origin) else {
        return Ok(true);
    };
    let mut granted = 0_usize;
    let mut stmt =
        conn.prepare("SELECT sender FROM messages WHERE urgent = 1 AND created_at_ms > ?1")?;
    let senders = stmt.query_map([now_ms - 3_600_000], |r| r.get::<_, String>(0))?;
    for sender in senders {
        let sender = sender?;
        if exact.contains(&sender) || prefixes.iter().any(|p| sender.starts_with(p.as_str())) {
            granted += 1;
        }
    }
    Ok(urgent_granted(granted))
}

/// The setting the first of `addresses` that has one was given.
pub fn setting_of(conn: &Connection, addresses: &[String]) -> Result<Option<Wake>, RpcError> {
    use rusqlite::OptionalExtension as _;
    for address in addresses {
        let found: Option<String> = conn
            .query_row(
                "SELECT wake FROM mail_wake WHERE address = ?1",
                [address],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(word) = found {
            return Ok(Some(store::word(&word)?));
        }
    }
    Ok(None)
}

pub(crate) fn set_setting(conn: &Connection, address: &str, wake: Wake) -> Result<(), RpcError> {
    conn.execute(
        "INSERT INTO mail_wake (address, wake) VALUES (?1, ?2)
         ON CONFLICT (address) DO UPDATE SET wake = excluded.wake",
        (address, store::text(&wake)),
    )?;
    Ok(())
}

/// The operator's list, in address order.
pub fn policy(conn: &Connection) -> Result<Vec<(String, May)>, RpcError> {
    let mut stmt = conn.prepare("SELECT sender, may FROM mail_policy ORDER BY sender")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get(0)?, store::word(&r.get::<_, String>(1)?)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(crate) fn set_policy(
    conn: &Connection,
    sender: &str,
    may: Option<May>,
) -> Result<(), RpcError> {
    match may {
        Some(may) => conn.execute(
            "INSERT INTO mail_policy (sender, may) VALUES (?1, ?2)
             ON CONFLICT (sender) DO UPDATE SET may = excluded.may",
            (sender, store::text(&may)),
        )?,
        None => conn.execute("DELETE FROM mail_policy WHERE sender = ?1", [sender])?,
    };
    Ok(())
}

/// Take off the operator's list every entry for an address that starts
/// with `prefix` (`ext:discord/`): exact addresses and prefixes ending in
/// `*` alike. The comparison is of plain characters, so `_` and `%` in a
/// name match only themselves, and `ext:disc/` is no part of
/// `ext:discord/`.
pub(crate) fn forget_senders_under(conn: &Connection, prefix: &str) -> Result<(), RpcError> {
    conn.execute(
        "DELETE FROM mail_policy WHERE substr(sender, 1, length(?1)) = ?1",
        [prefix],
    )?;
    Ok(())
}

/// One delivery waiting, with its message.
#[derive(Debug, Clone)]
pub struct Mailed {
    pub delivery: Delivery,
    pub message: Message,
}

/// The unread mail for `addresses` (one agent's, most telling first) that
/// may start a turn of it, oldest first. `default` is its setting when none
/// of the addresses was given one.
pub fn due(
    conn: &Connection,
    addresses: &[String],
    default: Wake,
) -> Result<Vec<Mailed>, RpcError> {
    let setting = setting_of(conn, addresses)?.unwrap_or(default);
    if setting == Wake::Never {
        return Ok(Vec::new());
    }
    let list = policy(conn)?;
    let mut out = Vec::new();
    for address in addresses {
        let unread = [DeliveryState::Held, DeliveryState::Notified];
        for delivery in store::inbox(conn, address, &unread, usize::MAX)? {
            let Some(message) = store::get_message(conn, &delivery.message)? else {
                continue;
            };
            let facts = Facts {
                kind: message.kind,
                direct: delivery.via == Via::Direct,
                blocking: message.blocking,
                urgent: message.urgent,
            };
            if wakes(
                setting,
                allowed(&list, &message.from, message.origin),
                facts,
            ) {
                out.push(Mailed { delivery, message });
            }
        }
    }
    out.sort_by_key(|m| m.message.created_at_ms);
    Ok(out)
}

/// The agent was handed `mailed` as a turn: each delivery is read.
pub fn heard(w: &mut Write<'_>, mailed: &[Mailed]) -> Result<(), RpcError> {
    for m in mailed {
        set_state(w, &m.delivery.id, DeliveryState::Read)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(kind: Kind, direct: bool, blocking: bool, urgent: bool) -> Facts {
        Facts {
            kind,
            direct,
            blocking,
            urgent,
        }
    }

    #[test]
    fn the_recipients_setting_decides_what_starts_a_turn() {
        let question = facts(Kind::Question, true, true, false);
        let note = facts(Kind::Message, true, false, false);
        let urgent = facts(Kind::Message, true, false, true);
        for f in [question, note, urgent] {
            assert!(!wakes(Wake::Never, true, f), "nothing means nothing");
            assert!(wakes(Wake::Direct, true, f));
            assert!(
                !wakes(Wake::Direct, false, f),
                "the sender may only leave mail"
            );
        }
        assert!(wakes(Wake::Blocking, true, question));
        assert!(!wakes(Wake::Blocking, true, note));
        assert!(
            wakes(Wake::Blocking, true, urgent),
            "urgent asks, and was granted"
        );
        // Never through a channel, and never a notice.
        assert!(!wakes(
            Wake::Direct,
            true,
            facts(Kind::Question, false, true, true)
        ));
        assert!(!wakes(
            Wake::Direct,
            true,
            facts(Kind::Notice, true, false, true)
        ));
    }

    #[test]
    fn the_operators_list_names_who_may_wake_and_a_gateways_names_start_as_mail_only() {
        let none: [(String, May); 0] = [];
        assert!(allowed(&none, "agent:me/t1", None));
        assert!(allowed(&none, "agent:k-bob/s1", Some(Origin::Team)));
        assert!(!allowed(&none, "ext:discord/hadi", Some(Origin::Gateway)));
        let list = [
            ("ext:discord/*".to_owned(), May::Wake),
            ("ext:discord/spam".to_owned(), May::Mail),
            ("agent:k-bob/*".to_owned(), May::Mail),
        ];
        assert!(allowed(&list, "ext:discord/hadi", Some(Origin::Gateway)));
        assert!(
            !allowed(&list, "ext:discord/spam", Some(Origin::Gateway)),
            "the longest entry decides"
        );
        assert!(!allowed(&list, "ext:slack/hadi", Some(Origin::Gateway)));
        assert!(!allowed(&list, "agent:k-bob/s1", Some(Origin::Team)));
        assert!(allowed(&list, "agent:k-eve/s1", Some(Origin::Team)));
    }

    #[test]
    fn the_urgent_quota_is_shared_by_whoever_could_mint_another_address() {
        assert_eq!(urgent_group("human:me", None), None, "this core's person");
        assert_eq!(urgent_group(SYSTEM, None), None);
        assert_eq!(
            urgent_group("agent:me/t7", None),
            Some((vec![], vec!["agent:me/".into()])),
            "every session here"
        );
        assert_eq!(
            urgent_group("run:r-abc123", None),
            Some((vec![], vec!["run:r-abc123/".into()]))
        );
        let device = Some((vec!["human:k-bob".into()], vec!["agent:k-bob/".into()]));
        assert_eq!(urgent_group("agent:k-bob/s1", Some(Origin::Team)), device);
        assert_eq!(
            urgent_group("human:k-bob", Some(Origin::Team)),
            device,
            "a teammate's person is whoever their core says"
        );
        assert_eq!(
            urgent_group("ext:discord/hadi", Some(Origin::Gateway)),
            Some((vec![], vec!["ext:discord/".into()]))
        );
    }

    #[test]
    fn urgent_is_granted_ten_times_an_hour() {
        assert!(urgent_granted(0));
        assert!(urgent_granted(URGENT_PER_HOUR - 1));
        assert!(!urgent_granted(URGENT_PER_HOUR));
    }
}
