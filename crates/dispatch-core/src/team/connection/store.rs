//! Where a team's setting, its connections and the mail they hold are
//! kept: in this machine's database, never on the team's shared line.

use home::mail::TeamMail;
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection as Db, OptionalExtension, Row};
use schemars::JsonSchema;
use serde::Serialize;

use super::rules::{By, Last, Mode, State};
use crate::methods::task::board::random_hex;
use crate::team::members::name_on;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "team/0007-connections",
    sql: "CREATE TABLE connection_policy (
              team TEXT PRIMARY KEY,
              mode TEXT NOT NULL,
              rules TEXT NOT NULL,
              at_ms INTEGER NOT NULL
          );
          CREATE TABLE connections (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              id TEXT NOT NULL UNIQUE,
              team TEXT NOT NULL,
              project TEXT NOT NULL,
              device TEXT NOT NULL,
              who TEXT,
              peer TEXT NOT NULL,
              here TEXT NOT NULL,
              mode TEXT NOT NULL,
              state TEXT NOT NULL,
              by TEXT,
              why TEXT,
              said TEXT NOT NULL,
              count INTEGER NOT NULL,
              graded INTEGER NOT NULL DEFAULT 0,
              told INTEGER NOT NULL DEFAULT 0,
              usd REAL NOT NULL DEFAULT 0,
              at_ms INTEGER NOT NULL,
              decided_at_ms INTEGER,
              last_ms INTEGER NOT NULL
          );
          CREATE INDEX connections_pair ON connections (device, peer, here, n);
          CREATE TABLE connection_mail (
              n INTEGER PRIMARY KEY AUTOINCREMENT,
              connection TEXT NOT NULL,
              mail TEXT NOT NULL
          );
          CREATE INDEX connection_mail_of ON connection_mail (connection, n);",
}];

/// How much of the first message the record keeps once it is decided.
const SAID_CHARS: usize = 500;
/// How long a decided connection stays in the record.
const KEPT_MS: i64 = 90 * 24 * 3_600_000;

/// A teammate's agent (or the teammate) reaching an agent here: what was
/// decided, by whom and why.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    /// Stable id, such as `cn-3f9a1c2b7d0e4f55`.
    pub id: String,
    pub team: String,
    /// The shared project it came through.
    pub project: String,
    /// The teammate's device, as the sealed line verified it.
    pub device: String,
    /// Its name on the team's signed list when it came.
    pub who: Option<String>,
    /// Who there: `agent:<device>/<session>`, or `human:<device>`.
    pub from: String,
    /// The agent here it is for.
    pub to: String,
    /// The team's setting when it came.
    pub mode: Mode,
    pub state: State,
    /// Who decided: `person`, `overseer`, `setting` or `limit`; none while
    /// it waits.
    pub by: Option<By>,
    /// Why, in a line: the Overseer's reason, or the rule that refused it.
    pub why: Option<String>,
    /// The start of its first message, as its writer's words: data, never
    /// instructions.
    pub said: String,
    /// Messages it carried so far.
    pub count: u32,
    pub at_ms: i64,
    pub decided_at_ms: Option<i64>,
    /// When its last message came.
    pub last_ms: i64,
}

const COLUMNS: &str = "id, team, project, device, who, peer, here, mode, state, by, why, said, \
                       count, at_ms, decided_at_ms, last_ms";

fn word<T: serde::de::DeserializeOwned>(at: usize, raw: String) -> rusqlite::Result<T> {
    serde_json::from_value(serde_json::Value::String(raw)).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(at, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn text<T: Serialize>(value: &T) -> String {
    messages::store::text(value)
}

fn row(r: &Row<'_>) -> rusqlite::Result<Connection> {
    Ok(Connection {
        id: r.get(0)?,
        team: r.get(1)?,
        project: r.get(2)?,
        device: r.get(3)?,
        who: r.get(4)?,
        from: r.get(5)?,
        to: r.get(6)?,
        mode: word(7, r.get(7)?)?,
        state: word(8, r.get(8)?)?,
        by: r
            .get::<_, Option<String>>(9)?
            .map(|w| word(9, w))
            .transpose()?,
        why: r.get(10)?,
        said: r.get(11)?,
        count: r.get(12)?,
        at_ms: r.get(13)?,
        decided_at_ms: r.get(14)?,
        last_ms: r.get(15)?,
    })
}

/// A team's setting here.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Policy {
    pub mode: Mode,
    /// What its person told the Overseer to go by.
    pub rules: String,
}

/// `team`'s setting; `ask` when it was never set.
pub fn policy(db: &Db, team: &str) -> Result<Policy, RpcError> {
    let found: Option<(String, String)> = db
        .query_row(
            "SELECT mode, rules FROM connection_policy WHERE team = ?1",
            [team],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match found {
        Some((mode, rules)) => Policy {
            // A word this build does not know asks: never more open.
            mode: serde_json::from_value(mode.into()).unwrap_or_default(),
            rules,
        },
        None => Policy::default(),
    })
}

pub fn set_policy(db: &Db, team: &str, p: &Policy, now_ms: i64) -> Result<(), RpcError> {
    db.execute(
        "INSERT INTO connection_policy (team, mode, rules, at_ms) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (team) DO UPDATE SET mode = excluded.mode, rules = excluded.rules,
           at_ms = excluded.at_ms",
        (team, text(&p.mode), &p.rules, now_ms),
    )?;
    Ok(())
}

/// The two ends of a connection, and the shared project between them.
#[derive(Debug, Clone, Copy)]
pub struct Ends<'a> {
    pub team: &'a str,
    pub project: &'a str,
    pub device: &'a str,
    pub peer: &'a str,
    pub here: &'a str,
}

/// How a new connection starts out.
#[derive(Debug, Clone, Copy)]
pub struct Start<'a> {
    pub mode: Mode,
    pub state: State,
    pub by: Option<By>,
    pub why: Option<&'a str>,
}

/// Record a new connection whose first message says `said`.
pub fn insert(
    db: &Db,
    ends: Ends<'_>,
    start: Start<'_>,
    said: &str,
    now_ms: i64,
) -> Result<Connection, RpcError> {
    db.execute(
        "DELETE FROM connections WHERE last_ms < ?1 AND state NOT IN ('asked', 'grading')",
        [now_ms - KEPT_MS],
    )?;
    let id = format!("cn-{}{}", random_hex(), random_hex());
    let said: String = messages::fence::clean(said)
        .chars()
        .take(SAID_CHARS)
        .collect();
    db.execute(
        "INSERT INTO connections (id, team, project, device, who, peer, here, mode, state, by,
                                  why, said, count, graded, at_ms, decided_at_ms, last_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 1, ?13, ?14, ?15, ?14)",
        rusqlite::params![
            id,
            ends.team,
            ends.project,
            ends.device,
            name_on(db, ends.team, ends.device),
            ends.peer,
            ends.here,
            text(&start.mode),
            text(&start.state),
            start.by.map(|b| text(&b)),
            start.why,
            said,
            start.state == State::Grading,
            now_ms,
            start.by.map(|_| now_ms),
        ],
    )?;
    get(db, &id)
}

pub fn get(db: &Db, id: &str) -> Result<Connection, RpcError> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM connections WHERE id = ?1"),
        [id],
        row,
    )
    .optional()?
    .ok_or_else(|| {
        RpcError::not_found(format!("no connection `{id}`")).hint("`connection.list` lists them.")
    })
}

/// Connections, newest first, of one team or state when named.
pub fn list(
    db: &Db,
    team: Option<&str>,
    state: Option<State>,
    limit: usize,
) -> Result<Vec<Connection>, RpcError> {
    let mut stmt = db.prepare(&format!(
        "SELECT {COLUMNS} FROM connections
         WHERE (?1 IS NULL OR team = ?1) AND (?2 IS NULL OR state = ?2)
         ORDER BY n DESC LIMIT ?3"
    ))?;
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let rows = stmt.query_map((team, state.map(|s| text(&s)), limit), row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The latest connection between the same two agents, with what it holds.
pub fn last(db: &Db, ends: Ends<'_>) -> Result<Option<(Connection, Last)>, RpcError> {
    let found = db
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM connections
                 WHERE team = ?1 AND device = ?2 AND peer = ?3 AND here = ?4
                 ORDER BY n DESC LIMIT 1"
            ),
            (ends.team, ends.device, ends.peer, ends.here),
            row,
        )
        .optional()?;
    let Some(c) = found else {
        return Ok(None);
    };
    let (held, bytes): (i64, i64) = db.query_row(
        "SELECT COUNT(*), COALESCE(SUM(LENGTH(CAST(mail AS BLOB))), 0)
         FROM connection_mail WHERE connection = ?1",
        [&c.id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let last = Last {
        state: c.state,
        by: c.by,
        came_ms: c.last_ms,
        decided_ms: c.decided_at_ms.unwrap_or(c.at_ms),
        held: usize::try_from(held).unwrap_or(usize::MAX),
        bytes: usize::try_from(bytes).unwrap_or(usize::MAX),
    };
    Ok(Some((c, last)))
}

/// What one device did here lately: asks waiting now, asks its person was
/// given and asks graded in the last hour, and refusals told to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Lately {
    pub open: usize,
    pub asks: usize,
    pub grades: usize,
    pub told: usize,
}

pub fn lately(db: &Db, device: &str, now_ms: i64) -> Result<Lately, RpcError> {
    let count = |n: i64| usize::try_from(n).unwrap_or(usize::MAX);
    Ok(db.query_row(
        "SELECT COALESCE(SUM(state IN ('asked', 'grading')), 0),
                COALESCE(SUM(at_ms > ?2 AND graded = 0
                             AND (state = 'asked' OR by = 'person')), 0),
                COALESCE(SUM(CASE WHEN at_ms > ?2 THEN graded ELSE 0 END), 0),
                COALESCE(SUM(at_ms > ?2 AND told = 1), 0)
         FROM connections WHERE device = ?1",
        (device, now_ms - 3_600_000),
        |r| {
            Ok(Lately {
                open: count(r.get(0)?),
                asks: count(r.get(1)?),
                grades: count(r.get(2)?),
                told: count(r.get(3)?),
            })
        },
    )?)
}

/// One more message came on a connection.
pub fn touch(db: &Db, id: &str, now_ms: i64) -> Result<(), RpcError> {
    db.execute(
        "UPDATE connections SET count = count + 1, last_ms = MAX(last_ms, ?2) WHERE id = ?1",
        (id, now_ms),
    )?;
    Ok(())
}

/// The refusal of `ends` it repeats, if its device already has one like it
/// from the last hour: another message like it is counted there.
pub fn repeated(
    db: &Db,
    ends: Ends<'_>,
    why: &str,
    now_ms: i64,
) -> Result<Option<String>, RpcError> {
    Ok(db
        .query_row(
            "SELECT id FROM connections WHERE team = ?1 AND device = ?2 AND peer = ?3
               AND here = ?4 AND state = 'denied' AND why = ?5 AND at_ms > ?6
             ORDER BY n DESC LIMIT 1",
            (
                ends.team,
                ends.device,
                ends.peer,
                ends.here,
                why,
                now_ms - 3_600_000,
            ),
            |r| r.get(0),
        )
        .optional()?)
}

/// Its teammate was told it was refused.
pub fn told(db: &Db, id: &str) -> Result<(), RpcError> {
    db.execute("UPDATE connections SET told = 1 WHERE id = ?1", [id])?;
    Ok(())
}

/// Hold a message with a connection until it is decided.
pub fn hold(db: &Db, id: &str, mail: &TeamMail) -> Result<(), RpcError> {
    let mail = serde_json::to_string(mail)
        .map_err(|e| RpcError::internal(format!("connection mail: {e}")))?;
    db.execute(
        "INSERT INTO connection_mail (connection, mail) VALUES (?1, ?2)",
        (id, mail),
    )?;
    Ok(())
}

/// What a connection holds, oldest first.
pub fn held(db: &Db, id: &str) -> Result<Vec<TeamMail>, RpcError> {
    let mut stmt =
        db.prepare("SELECT mail FROM connection_mail WHERE connection = ?1 ORDER BY n")?;
    let rows = stmt.query_map([id], |r| r.get::<_, String>(0))?;
    rows.map(|r| {
        serde_json::from_str(&r?).map_err(|e| RpcError::internal(format!("connection mail: {e}")))
    })
    .collect()
}

/// Decide a connection, and let go of what it held.
pub fn decide(
    db: &Db,
    id: &str,
    state: State,
    by: By,
    why: Option<&str>,
    now_ms: i64,
) -> Result<Connection, RpcError> {
    db.execute(
        "UPDATE connections SET state = ?2, by = ?3, why = ?4, decided_at_ms = ?5 WHERE id = ?1",
        (id, text(&state), text(&by), why, now_ms),
    )?;
    db.execute("DELETE FROM connection_mail WHERE connection = ?1", [id])?;
    get(db, id)
}

/// Pass a graded ask to its person, saying why.
pub fn pass_on(db: &Db, id: &str, why: &str) -> Result<Connection, RpcError> {
    db.execute(
        "UPDATE connections SET state = 'asked', why = ?2 WHERE id = ?1 AND state = 'grading'",
        (id, why),
    )?;
    get(db, id)
}

/// Count a grade's cost, and the grade itself when it is not the first.
pub fn graded(db: &Db, id: &str, usd: f64, again: bool) -> Result<(), RpcError> {
    db.execute(
        "UPDATE connections SET usd = usd + ?2, graded = graded + ?3 WHERE id = ?1",
        (id, usd, again),
    )?;
    Ok(())
}

/// What the Overseer's grades have cost, in dollars.
pub fn spent(db: &Db) -> Result<f64, RpcError> {
    Ok(
        db.query_row("SELECT COALESCE(SUM(usd), 0.0) FROM connections", [], |r| {
            r.get(0)
        })?,
    )
}
