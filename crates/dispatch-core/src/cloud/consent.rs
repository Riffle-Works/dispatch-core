//! Who may move sign-ins to another machine or join it to teams, decided in
//! the method, never by a client. The person's own terminal (the operator
//! over the socket or stdio) is the person: the CLI's question was theirs. A
//! session (an agent, the Overseer) asks its person through a gate that shows
//! the machine, its host, the sign-ins that go and the teams it joins, then
//! calls again with that gate: once, for exactly what was shown. Anyone else
//! (a token's script, code in the core, a phone) is refused.

use kernel::methods::{Caller, Ctx, Tier, Transport};
use kernel::rpc::{ErrorKind, RpcError};
use kernel::store::Migration;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "cloud/0001-approvals",
    sql: "CREATE TABLE cloud_approvals (gate TEXT PRIMARY KEY, used_ms INTEGER NOT NULL);",
}];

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
            sign_ins: sorted(sign_ins),
            teams: sorted(teams),
        }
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
    let place = match (&s.target, &s.host) {
        (Some(t), Some(h)) => format!(" ({t} host {h})"),
        (Some(t), None) => format!(" ({t})"),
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

/// Whether a gate's answer allows `now`: a cloud-setup gate, approved, for
/// exactly what was shown, not used before.
pub fn check_answer(
    data: &Value,
    choice: Option<&str>,
    now: &Shown,
    used: bool,
) -> Result<(), String> {
    if data["type"] != "cloud-setup" {
        return Err("that gate is not a cloud setup".into());
    }
    let shown: Shown = serde_json::from_value(data["shown"].clone()).map_err(|e| e.to_string())?;
    if &shown != now {
        return Err("this is not what your person was shown; ask again".into());
    }
    match choice {
        Some("approve") if !used => Ok(()),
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

/// Decide for this call: the person goes; a session asks, or goes on its gate's yes.
pub fn allow(ctx: &Ctx<'_>, shown: &Shown, approval: Option<&str>) -> Result<Allowed, RpcError> {
    match who(ctx.caller.tier, ctx.caller.transport) {
        Who::Person => return Ok(Allowed::Go(ctx.caller)),
        Who::Refused => {
            return Err(RpcError::new(
                ErrorKind::Forbidden,
                "only you, from your own terminal, or an agent through your gate may do this",
            ));
        }
        Who::Session => {}
    }
    let Some(gate) = approval else {
        let data = json!({ "type": "cloud-setup", "shown": shown });
        let ask = json!({ "type": "cloud-setup", "body": body(shown), "data": { "shown": data["shown"] } });
        let asked = ctx.kernel.call(ctx.caller, "gate.ask", ask)?;
        return Ok(Allowed::Asked(
            asked["message"]["id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        ));
    };
    let got = ctx
        .kernel
        .call(ctx.caller, "gate.get", json!({ "gate": gate }))?;
    ctx.kernel.write(|w| {
        let used: bool = w
            .conn()
            .query_row(
                "SELECT 1 FROM cloud_approvals WHERE gate = ?1",
                [gate],
                |_| Ok(()),
            )
            .is_ok();
        check_answer(
            &got["gate"]["data"],
            got["answer"]["choice"].as_str(),
            shown,
            used,
        )
        .map_err(|why| RpcError::new(ErrorKind::Forbidden, why))?;
        w.conn().execute(
            "INSERT INTO cloud_approvals (gate, used_ms) VALUES (?1, ?2)",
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
    fn a_gate_allows_exactly_what_it_showed_once() {
        let shown = Shown::new(
            "add",
            "cloud",
            Some("ssh"),
            Some("box"),
            &["github".into()],
            &[],
        );
        let data = json!({ "type": "cloud-setup", "shown": shown });
        assert_eq!(check_answer(&data, Some("approve"), &shown, false), Ok(()));
        assert!(
            check_answer(&data, Some("approve"), &shown, true)
                .unwrap_err()
                .contains("used")
        );
        assert!(check_answer(&data, Some("deny"), &shown, false).is_err());
        assert!(check_answer(&data, None, &shown, false).is_err());
        let more = Shown::new(
            "add",
            "cloud",
            Some("ssh"),
            Some("box"),
            &["github".into(), "claude".into()],
            &[],
        );
        assert!(
            check_answer(&data, Some("approve"), &more, false)
                .unwrap_err()
                .contains("not what")
        );
        let other = json!({ "type": "tool-approval", "shown": shown });
        assert!(check_answer(&other, Some("approve"), &shown, false).is_err());
    }

    #[test]
    fn the_gate_names_the_host_the_sign_ins_and_the_teams() {
        let shown = Shown::new(
            "add",
            "cloud",
            Some("ssh"),
            Some("me@box"),
            &["github".into(), "claude".into()],
            &["t-1".into()],
        );
        let text = body(&shown);
        assert!(
            text.contains("me@box") && text.contains("claude, github") && text.contains("t-1"),
            "{text}"
        );
    }
}
