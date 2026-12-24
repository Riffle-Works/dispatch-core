//! `connection.*`: the setting for each team, the record of who connected
//! to this machine's agents, and the person's answers. The person's alone:
//! no session, the Overseer's included, may change or answer any of it.

use kernel::methods::{Access, Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rules::{self, By, Mode, State};
use super::store::{self, Connection, Policy};
use super::{Changed, EVENT, arrive};
use crate::team::members::is_member;

/// How long the person's rules for the Overseer may be.
const RULES_CHARS: usize = 2_000;
const LISTED: usize = 50;
const LISTED_MOST: usize = 500;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PolicyParams {
    /// The team to set. Leave out to read every team's setting.
    team: Option<String>,
    /// `deny`: nobody on the team reaches this machine's agents. `ask`: you
    /// are asked for each new conversation. `overseer`: the Overseer grades
    /// each ask, allows what is plainly fine and passes you the rest.
    mode: Option<Mode>,
    /// What the Overseer goes by when it grades, in your words, such as
    /// "Bob may ask about the API". Empty clears it.
    rules: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct TeamPolicy {
    team: String,
    mode: Mode,
    rules: String,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Policies {
    /// Every team this machine is on; `ask` where it was never set.
    teams: Vec<TeamPolicy>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ListParams {
    team: Option<String>,
    /// Only those in this state.
    state: Option<State>,
    /// At most this many, newest first (default 50, most 500).
    limit: Option<usize>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Connections {
    connections: Vec<Connection>,
}

/// The person's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Choice {
    Allow,
    Deny,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AnswerParams {
    /// The connection's id.
    connection: String,
    /// `allow`: deliver what waits, and let these two agents go on talking
    /// until it is quiet for a day. `deny`: refuse it, and more like it for
    /// an hour.
    choice: Choice,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EndParams {
    /// The connection's id.
    connection: String,
}

fn policies(ctx: &Ctx<'_>) -> Result<Policies, RpcError> {
    ctx.kernel.read(|db| {
        let mut stmt = db.prepare("SELECT id FROM teams ORDER BY id")?;
        let ids: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut teams = Vec::new();
        for team in ids {
            let p = store::policy(db, &team)?;
            teams.push(TeamPolicy {
                team,
                mode: p.mode,
                rules: p.rules,
            });
        }
        Ok(Policies { teams })
    })
}

fn set_policy(ctx: &Ctx<'_>, p: PolicyParams) -> Result<Policies, RpcError> {
    let Some(team) = p.team else {
        if p.mode.is_some() || p.rules.is_some() {
            return Err(RpcError::invalid_params("team: name the team to set"));
        }
        return policies(ctx);
    };
    if p.rules
        .as_ref()
        .is_some_and(|r| r.chars().count() > RULES_CHARS)
    {
        return Err(RpcError::invalid_params(format!(
            "rules: at most {RULES_CHARS} characters"
        )));
    }
    ctx.kernel.write(|w| {
        let known: Option<String> = w
            .conn()
            .query_row("SELECT id FROM teams WHERE id = ?1", [&team], |r| r.get(0))
            .optional()?;
        if known.is_none() {
            return Err(
                RpcError::not_found(format!("this machine is not on a team `{team}`"))
                    .hint("`team.members` lists yours."),
            );
        }
        let was = store::policy(w.conn(), &team)?;
        let new = Policy {
            mode: p.mode.unwrap_or(was.mode),
            rules: p.rules.unwrap_or(was.rules),
        };
        store::set_policy(w.conn(), &team, &new, kernel::now_ms())?;
        if new.mode == Mode::Deny {
            close(w, &team)?;
        }
        Ok(())
    })?;
    policies(ctx)
}

/// The team was set to `deny`: what waits is refused, and what the person
/// allowed ends, so turning it back on starts from asking again. What the
/// Overseer let through is over already, and stays on record as its own.
fn close(w: &mut kernel::Write<'_>, team: &str) -> Result<(), RpcError> {
    for state in [State::Grading, State::Asked] {
        for c in store::list(w.conn(), Some(team), Some(state), usize::MAX)? {
            arrive::deny(w, &c, By::Setting, rules::CLOSED)?;
        }
    }
    for c in store::list(w.conn(), Some(team), Some(State::Allowed), usize::MAX)? {
        if c.by == Some(By::Person) {
            end(w, &c, By::Setting)?;
        }
    }
    Ok(())
}

/// Whoever is off `team`'s list has no conversation here any more, whether
/// it waits or was let in.
pub fn end_departed(w: &mut kernel::Write<'_>, team: &str) -> Result<(), RpcError> {
    for state in [State::Grading, State::Asked, State::Allowed] {
        for c in store::list(w.conn(), Some(team), Some(state), usize::MAX)? {
            if !is_member(w.conn(), team, &c.device)? {
                end(w, &c, By::Setting)?;
            }
        }
    }
    Ok(())
}

fn end(w: &mut kernel::Write<'_>, c: &Connection, by: By) -> Result<Connection, RpcError> {
    let now = kernel::now_ms();
    let done = store::decide(w.conn(), &c.id, State::Ended, by, c.why.as_deref(), now)?;
    arrive::changed(w, done.clone())?;
    Ok(done)
}

/// The person's answer to an ask that waits, on them or on the Overseer.
fn answer(ctx: &Ctx<'_>, operator: &str, p: &AnswerParams) -> Result<Connection, RpcError> {
    ctx.kernel.write(|w| {
        let c = store::get(w.conn(), &p.connection)?;
        if !matches!(c.state, State::Asked | State::Grading) {
            return Err(RpcError::conflict(format!(
                "`{}` is decided already: {}",
                c.id,
                messages::store::text(&c.state)
            )));
        }
        match p.choice {
            Choice::Allow => arrive::allow(w, operator, &c, By::Person, None),
            Choice::Deny => arrive::deny(w, &c, By::Person, "You said no."),
        }
    })
}

pub fn register(table: &mut MethodTable, operator: &str) {
    table.add_migrations(store::MIGRATIONS);
    table.add_event(event::<Changed>(
        EVENT,
        "A teammate's connection to an agent here started, was decided, or carried more.",
        "Show `connection` as it is now; one `asked` waits on the person.",
    ));
    table.add(method(
        "connection.policy",
        "Choose what happens when a teammate, or their agent, connects to an agent on this \
         machine, or read the choice for each team.\n\n\
         `deny` refuses, `ask` (what a team starts with) asks you for each new \
         conversation, and `overseer` has the Overseer grade each message: it allows what \
         is plainly fine and passes you the rest, as it does whenever it cannot run. The \
         choice is this machine's and is checked here, whatever the sender's app does. An \
         answer to a conversation your own agent started always comes back, and messages to \
         you in person always reach you. Setting `deny` also ends what was allowed.",
        set_policy,
    ));
    table.add(method(
        "connection.list",
        "Who on your teams connected to agents on this machine, newest first: what was \
         decided, by whom (you, the Overseer, the setting or a limit) and why. Kept 90 days.",
        |ctx, p: ListParams| {
            let limit = p.limit.unwrap_or(LISTED).min(LISTED_MOST);
            ctx.kernel.read(|db| {
                Ok(Connections {
                    connections: store::list(db, p.team.as_deref(), p.state, limit)?,
                })
            })
        },
    ));
    let me = operator.to_owned();
    table.add(
        method(
            "connection.answer",
            "Answer a teammate's ask to reach an agent here: `allow` or `deny`.\n\n\
             `allow` delivers what waits and lets those two agents go on talking until it is \
             quiet for a day; `connection.end` ends it sooner. `deny` refuses it, and more \
             from the same agent for an hour.",
            move |ctx, p: AnswerParams| answer(ctx, &me, &p),
        )
        .positional(&["connection", "choice"])
        .access(Access::Decide),
    );
    table.add(
        method(
            "connection.end",
            "End a conversation you allowed: the next message asks again.",
            |ctx, p: EndParams| {
                ctx.kernel.write(|w| {
                    let c = store::get(w.conn(), &p.connection)?;
                    if c.state != State::Allowed {
                        return Err(RpcError::conflict(format!("`{}` is not open", c.id)));
                    }
                    end(w, &c, By::Person)
                })
            },
        )
        .positional(&["connection"])
        .access(Access::Decide),
    );
}
