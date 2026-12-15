//! Who may move sign-ins to another machine or join it to teams, decided in
//! the method, never by a client. The person's own terminal (the operator
//! over the socket or stdio) is the person: the CLI's question was theirs. A
//! session (an agent, the Overseer) gets a gate only this method can raise,
//! its text made from the very `Shown` that is stored with the pending call;
//! the session goes on once, with that gate, for exactly that. Anyone else
//! (a token's script, code in the core, a phone) is refused.

use kernel::methods::{Caller, Ctx, Tier, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use kernel::store::Migration;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: "cloud/0001-approvals",
        sql: "CREATE TABLE cloud_approvals (gate TEXT PRIMARY KEY, used_ms INTEGER NOT NULL);",
    },
    // Each gate cloud setup raised: who asked, exactly what it shows, and
    // when its yes was used.
    Migration {
        id: "cloud/0002-pending",
        sql: "CREATE TABLE cloud_pending (
                  gate TEXT PRIMARY KEY,
                  session INTEGER NOT NULL,
                  shown TEXT NOT NULL,
                  used_ms INTEGER
              );",
    },
];

/// Who is calling, for consent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    Person,
    Session,
    Refused,
}

pub fn who(tier: Tier, transport: Transport) -> Who {
    match (tier, transport) {
        (Tier::Operator, Transport::Socket | Transport::Stdio) => Who::Person,
        (Tier::Session(_), _) => Who::Session,
        _ => Who::Refused,
    }
}

/// What the person agrees to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    /// `add` or `join`.
    pub action: String,
    pub machine: String,
    pub target: Option<String>,
    pub host: Option<String>,
    /// The Railway workspace the project is made in.
    #[serde(default)]
    pub workspace: Option<String>,
    pub sign_ins: Vec<String>,
    pub teams: Vec<String>,
}

impl Shown {
    pub fn new(
        action: &str,
        machine: &str,
        target: Option<&str>,
        host: Option<&str>,
        sign_ins: &[String],
        teams: &[String],
    ) -> Shown {
        let sorted = |v: &[String]| {
            let mut v = v.to_vec();
            v.sort();
            v.dedup();
            v
        };
        Shown {
            action: action.into(),
            machine: machine.into(),
            target: target.map(str::to_owned),
            host: host.map(str::to_owned),
            workspace: None,
            sign_ins: sorted(sign_ins),
            teams: sorted(teams),
        }
    }

    pub fn in_workspace(mut self, workspace: Option<&str>) -> Shown {
        self.workspace = workspace.map(str::to_owned);
        self
    }
}

/// The gate's text: everything that leaves this machine, by name.
pub fn body(s: &Shown) -> String {
    let none = |v: &[String]| {
        if v.is_empty() {
            "none".to_owned()
        } else {
            v.join(", ")
        }
    };
    let place = match (&s.target, &s.host, &s.workspace) {
        (Some(t), Some(h), _) => format!(" ({t} host {h})"),
        (Some(t), None, Some(w)) => format!(" ({t} workspace {w})"),
        (Some(t), None, None) => format!(" ({t})"),
        _ => String::new(),
    };
    let what = if s.action == "add" {
        "set up"
    } else {
        "join to your teams"
    };
    format!(
        "An agent asks to {what} the machine `{}`{place}.\n\nSign-ins copied there, which can act \
         as you: {}.\nTeams it joins, which gives it their keys: {}.",
        s.machine,
        none(&s.sign_ins),
        none(&s.teams)
    )
}

/// A gate cloud setup raised, as stored with its pending call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub session: i64,
    pub shown: Shown,
    pub used: bool,
}

/// Whether a gate's answer allows this call: a gate this method raised for
/// this session, for exactly `now`, approved, not used before.
pub fn check_answer(
    pending: Option<&Pending>,
    session: i64,
    choice: Option<&str>,
    now: &Shown,
) -> Result<(), String> {
    let Some(p) = pending else {
        return Err("that gate was not raised by cloud setup".into());
    };
    if p.session != session {
        return Err("that gate was asked by another session".into());
    }
    if &p.shown != now {
        return Err("this is not what your person was shown; ask again".into());
    }
    match choice {
        Some("approve") if !p.used => Ok(()),
        Some("approve") => Err("that approval was used already".into()),
        Some(_) => Err("your person said no".into()),
        None => Err("your person has not answered yet".into()),
    }
}

/// Go on, making team invites as this caller; or a gate was asked.
pub enum Allowed {
    Go(Caller),
    Asked(String),
}

fn pending(conn: &rusqlite::Connection, gate: &str) -> Result<Option<Pending>, RpcError> {
    let row: Option<(i64, String, Option<i64>)> = conn
        .query_row(
            "SELECT session, shown, used_ms FROM cloud_pending WHERE gate = ?1",
            [gate],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    row.map(|(session, shown, used)| {
        let shown = serde_json::from_str(&shown).map_err(|e| RpcError::internal(e.to_string()))?;
        Ok(Pending {
            session,
            shown,
            used: used.is_some(),
        })
    })
    .transpose()
}

/// Decide for this call: the person goes; a session asks, or goes on its gate's yes.
pub fn allow(ctx: &Ctx<'_>, shown: &Shown, approval: Option<&str>) -> Result<Allowed, RpcError> {
    let session = match (
        who(ctx.caller.tier, ctx.caller.transport),
        ctx.caller.session_row(),
    ) {
        (Who::Person, _) => return Ok(Allowed::Go(ctx.caller)),
        (Who::Session, Some(n)) => n,
        _ => {
            return Err(RpcError::new(
                ErrorKind::Forbidden,
                "only you, from your own terminal, or an agent through your gate may do this",
            ));
        }
    };
    let Some(gate) = approval else {
        // In process: only this method raises a cloud-setup gate (`gate.ask` refuses clients).
        let inside = Caller {
            transport: Transport::InProcess,
            ..ctx.caller
        };
        let ask = json!({ "type": "cloud-setup", "body": body(shown), "data": { "shown": shown } });
        let asked = ctx.kernel.call(inside, "gate.ask", ask)?;
        let id = asked["message"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let text = serde_json::to_string(shown).map_err(|e| RpcError::internal(e.to_string()))?;
        ctx.kernel.write(|w| {
            w.conn().execute(
                "INSERT INTO cloud_pending (gate, session, shown) VALUES (?1, ?2, ?3)",
                (&id, session, &text),
            )?;
            Ok(())
        })?;
        return Ok(Allowed::Asked(id));
    };
    let got = ctx
        .kernel
        .call(ctx.caller, "gate.get", json!({ "gate": gate }))?;
    ctx.kernel.write(|w| {
        let p = pending(w.conn(), gate)?;
        check_answer(p.as_ref(), session, got["answer"]["choice"].as_str(), shown)
            .map_err(|why| RpcError::new(ErrorKind::Forbidden, why))?;
        w.conn().execute(
            "UPDATE cloud_pending SET used_ms = ?2 WHERE gate = ?1 AND used_ms IS NULL",
            (gate, kernel::now_ms()),
        )?;
        Ok(())
    })?;
    // The person's yes is the authority: the invite is theirs.
    Ok(Allowed::Go(Caller::new(Transport::InProcess)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown() -> Shown {
        Shown::new(
            "add",
            "cloud",
            Some("ssh"),
            Some("box"),
            &["github".into()],
            &[],
        )
    }

    #[test]
    fn only_the_persons_own_terminal_is_the_person() {
        assert_eq!(who(Tier::Operator, Transport::Socket), Who::Person);
        assert_eq!(who(Tier::Operator, Transport::Stdio), Who::Person);
        assert_eq!(who(Tier::Operator, Transport::InProcess), Who::Refused);
        assert_eq!(who(Tier::Operator, Transport::WebSocket), Who::Refused);
        assert_eq!(who(Tier::Token(1), Transport::Socket), Who::Refused);
        assert_eq!(who(Tier::Phone(1), Transport::Relay), Who::Refused);
        assert_eq!(who(Tier::Session(3), Transport::Socket), Who::Session);
    }

    #[test]
    fn a_gate_allows_exactly_what_it_stored_once_for_the_session_that_asked() {
        let p = Pending {
            session: 3,
            shown: shown(),
            used: false,
        };
        assert_eq!(check_answer(Some(&p), 3, Some("approve"), &shown()), Ok(()));
        assert!(
            check_answer(None, 3, Some("approve"), &shown())
                .unwrap_err()
                .contains("not raised")
        );
        assert!(
            check_answer(Some(&p), 4, Some("approve"), &shown())
                .unwrap_err()
                .contains("another session")
        );
        let used = Pending {
            used: true,
            ..p.clone()
        };
        assert!(
            check_answer(Some(&used), 3, Some("approve"), &shown())
                .unwrap_err()
                .contains("used")
        );
        assert!(check_answer(Some(&p), 3, Some("deny"), &shown()).is_err());
        assert!(check_answer(Some(&p), 3, None, &shown()).is_err());
        let more = Shown::new(
            "add",
            "cloud",
            Some("ssh"),
            Some("box"),
            &["github".into(), "claude".into()],
            &[],
        );
        assert!(
            check_answer(Some(&p), 3, Some("approve"), &more)
                .unwrap_err()
                .contains("not what")
        );
    }

    #[test]
    fn the_gate_names_the_host_or_workspace_the_sign_ins_and_the_teams() {
        let s = Shown::new(
            "add",
            "cloud",
            Some("ssh"),
            Some("me@box"),
            &["github".into(), "claude".into()],
            &["t-1".into()],
        );
        let text = body(&s);
        assert!(
            text.contains("me@box") && text.contains("claude, github") && text.contains("t-1"),
            "{text}"
        );
        let r = Shown::new("add", "cloud", Some("railway"), None, &[], &[])
            .in_workspace(Some("w-team"));
        assert!(
            body(&r).contains("railway workspace w-team"),
            "{}",
            body(&r)
        );
        let other = r.clone().in_workspace(Some("w-mine"));
        let p = Pending {
            session: 1,
            shown: r,
            used: false,
        };
        assert!(
            check_answer(Some(&p), 1, Some("approve"), &other)
                .unwrap_err()
                .contains("not what")
        );
    }
}
