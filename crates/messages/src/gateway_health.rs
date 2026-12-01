//! A gateway's health, as the core saw it: whether the session holding it
//! is there, when it last read its mail, and what it last said of the far
//! side (`gateway.report`). A gateway that died shows here, where people
//! look, instead of only as mail that never arrives.

use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sessions::store::State;

pub const MIGRATIONS: &[Migration] = &[Migration {
    // When each gateway last read its mail, and what it last reported.
    id: "messages/0008-gateway-health",
    sql: "ALTER TABLE gateways ADD COLUMN last_read_ms INTEGER;
          ALTER TABLE gateways ADD COLUMN report_state TEXT;
          ALTER TABLE gateways ADD COLUMN report_detail TEXT;
          ALTER TABLE gateways ADD COLUMN reported_at_ms INTEGER;",
}];

/// A held read lasts at most 50 seconds; a gateway that reads in a loop
/// reads again well inside this.
pub const QUIET_AFTER_MS: i64 = 3 * 60 * 1000;

const MAX_DETAIL_CHARS: usize = 300;

/// What a gateway says of the far side it connects to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ReportState {
    /// Connected and carrying mail.
    Connected,
    /// Trying to connect, or connecting again.
    Connecting,
    /// The far side refused it or cannot be reached.
    Trouble,
}

/// A gateway's last word about itself.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub state: ReportState,
    /// Its own words: theirs, not checked.
    pub detail: Option<String>,
    pub at_ms: i64,
}

/// One word for a gateway's health.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    /// Its session is there and reads its mail.
    Ok,
    /// Given and registered, but it has not read its mail yet.
    Waiting,
    /// It said it is connecting to the far side.
    Connecting,
    /// It said the far side refused it or cannot be reached.
    Trouble,
    /// It has not read its mail for a while, or the core stopped hearing
    /// from its session.
    Quiet,
    /// Its session ended: mail for its names waits until it joins again.
    Away,
}

/// A gateway's health with what it was judged from.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Seen {
    pub health: Health,
    /// Where the session holding it is, when it has said or the core saw.
    pub holder_state: Option<State>,
    /// When it last read its mail.
    pub last_read_ms: Option<i64>,
    /// What it last said of the far side (`gateway.report`).
    pub report: Option<Report>,
}

impl Default for Seen {
    fn default() -> Self {
        Seen {
            health: Health::Away,
            holder_state: None,
            last_read_ms: None,
            report: None,
        }
    }
}

/// `gateway`'s health now, given where its holder is.
pub fn judge(
    conn: &Connection,
    gateway: &str,
    present: bool,
    holder: Option<State>,
    now_ms: i64,
) -> Result<Seen, RpcError> {
    let (last_read_ms, report) = seen(conn, gateway)?;
    Ok(Seen {
        health: health(
            present,
            holder,
            last_read_ms,
            report.as_ref().map(|r| r.state),
            now_ms,
        ),
        holder_state: holder,
        last_read_ms,
        report,
    })
}

/// Where a gateway stands, from what the core saw.
pub fn health(
    present: bool,
    holder: Option<State>,
    last_read_ms: Option<i64>,
    report: Option<ReportState>,
    now_ms: i64,
) -> Health {
    if !present {
        return Health::Away;
    }
    match holder {
        Some(State::Ended) => return Health::Away,
        Some(State::Stalled) => return Health::Quiet,
        _ => {}
    }
    match report {
        Some(ReportState::Trouble) => return Health::Trouble,
        Some(ReportState::Connecting) => return Health::Connecting,
        _ => {}
    }
    match last_read_ms {
        None => Health::Waiting,
        Some(at) if now_ms - at > QUIET_AFTER_MS => Health::Quiet,
        Some(_) => Health::Ok,
    }
}

/// The session `session` read its mail: every gateway it holds was seen.
pub fn read_by(conn: &Connection, session: &str, now_ms: i64) -> Result<(), RpcError> {
    conn.execute(
        "UPDATE gateways SET last_read_ms = ?2 WHERE session = ?1",
        rusqlite::params![session, now_ms],
    )?;
    Ok(())
}

/// Keep a gateway's last word about itself, cleaned to one short line.
pub fn report(
    conn: &Connection,
    gateway: &str,
    state: ReportState,
    detail: Option<&str>,
    now_ms: i64,
) -> Result<(), RpcError> {
    let detail = detail
        .map(|d| {
            crate::fence::clean(d)
                .replace(['\n', '\t'], " ")
                .chars()
                .take(MAX_DETAIL_CHARS)
                .collect::<String>()
        })
        .filter(|d| !d.trim().is_empty());
    let state = serde_json::to_value(state)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned));
    conn.execute(
        "UPDATE gateways SET report_state = ?2, report_detail = ?3, reported_at_ms = ?4
         WHERE name = ?1",
        rusqlite::params![gateway, state, detail, now_ms],
    )?;
    Ok(())
}

/// What the core keeps of a gateway's health: its last read and report.
pub fn seen(conn: &Connection, gateway: &str) -> Result<(Option<i64>, Option<Report>), RpcError> {
    let row = conn
        .query_row(
            "SELECT last_read_ms, report_state, report_detail, reported_at_ms
             FROM gateways WHERE name = ?1",
            [gateway],
            |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((last_read, state, detail, at)) = row else {
        return Ok((None, None));
    };
    let report = state
        .and_then(|s| serde_json::from_value::<ReportState>(serde_json::Value::from(s)).ok())
        .map(|state| Report {
            state,
            detail,
            at_ms: at.unwrap_or_default(),
        });
    Ok((last_read, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_is_the_session_first_then_its_word_then_its_reading() {
        let now = 10 * 60 * 1000;
        let read = Some(now - 1000);
        assert_eq!(health(false, None, read, None, now), Health::Away);
        assert_eq!(
            health(true, Some(State::Ended), read, None, now),
            Health::Away
        );
        assert_eq!(
            health(true, Some(State::Stalled), read, None, now),
            Health::Quiet
        );
        assert_eq!(
            health(
                true,
                Some(State::Idle),
                read,
                Some(ReportState::Trouble),
                now
            ),
            Health::Trouble
        );
        assert_eq!(
            health(
                true,
                Some(State::Idle),
                None,
                Some(ReportState::Connecting),
                now
            ),
            Health::Connecting
        );
        assert_eq!(
            health(true, Some(State::Working), None, None, now),
            Health::Waiting
        );
        assert_eq!(
            health(
                true,
                Some(State::Idle),
                read,
                Some(ReportState::Connected),
                now
            ),
            Health::Ok
        );
        assert_eq!(
            health(
                true,
                Some(State::Idle),
                Some(now - QUIET_AFTER_MS - 1),
                None,
                now
            ),
            Health::Quiet
        );
    }
}
