//! The morning brief, done: the Overseer's worker posts it when it is due
//! (`brief_when`) as a line of Main's conversation, `overseer.brief.now`
//! posts one by hand, and `overseer.brief.set` moves it or turns it off.
//!
//! It is a line like any other, so `overseer.line` tells every screen of
//! it. It starts no turn: the Overseer's agent hears of it with whatever is
//! said next. A morning with nothing to say posts nothing.

use kernel::Kernel;
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::brief::{self, Brief};
use super::brief_gather::{Look, gather};
use super::brief_when::{self as when, Awake, Due, State};
use super::line_refs::LineRefs;
use super::live::say_with;
use super::scope::{Scope, manager_for};
use crate::methods::clock;
use crate::methods::task::board::Board;

/// Where the state is kept. Made when first written and not a migration, so
/// an older core still opens the database.
const TABLE: &str = "CREATE TABLE IF NOT EXISTS overseer_brief (
    only INTEGER PRIMARY KEY CHECK (only = 1),
    data TEXT NOT NULL
);";

fn read(conn: &Connection) -> Result<Option<State>, RpcError> {
    let there: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'overseer_brief')",
        [],
        |r| r.get(0),
    )?;
    if !there {
        return Ok(None);
    }
    let raw: Option<String> = conn
        .query_row("SELECT data FROM overseer_brief WHERE only = 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    // One that cannot be read starts over: it holds a setting and a date.
    Ok(raw.and_then(|raw| serde_json::from_str(&raw).ok()))
}

fn write(conn: &Connection, s: &State) -> Result<(), RpcError> {
    conn.execute_batch(TABLE)?;
    let data = serde_json::to_string(s).map_err(|e| RpcError::internal(format!("brief: {e}")))?;
    conn.execute(
        "INSERT OR REPLACE INTO overseer_brief (only, data) VALUES (1, ?1)",
        [data],
    )?;
    Ok(())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    /// Whether it comes at all.
    on: Option<bool>,
    /// The time of day it comes, on its person's 24-hour clock, such as
    /// `08:00`.
    at: Option<String>,
}

/// The morning brief's settings, when the next one comes, and the last.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Briefs {
    on: bool,
    /// Its time of day on its person's 24-hour clock, such as `08:00`.
    at: String,
    /// The time zone that is in, on a server that goes by the clock of the
    /// machine that set it up; none where it is this machine's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    zone: Option<String>,
    /// When the next one comes, if there is anything to say then; none
    /// while it is off, or while the Overseer is.
    next_at_ms: Option<i64>,
    /// The last one posted.
    latest: Option<Brief>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Posted {
    /// The brief posted; none when there was nothing to say.
    brief: Option<Brief>,
}

fn show(conn: &Connection, s: &State, now: i64, offset: i32) -> Result<Briefs, RpcError> {
    let willing = super::grants::willing(conn)?;
    Ok(Briefs {
        on: s.on,
        at: when::clock(s.at),
        zone: clock::told(conn)?.and_then(|c| c.zone),
        next_at_ms: when::next(s, now, offset).filter(|_| willing),
        latest: s.latest.clone(),
    })
}

fn get(ctx: &Ctx<'_>) -> Result<Briefs, RpcError> {
    let now = kernel::now_ms();
    ctx.kernel.read(|conn| {
        let offset = clock::offset(conn, now)?.unwrap_or(0);
        let s = read(conn)?.unwrap_or_else(|| when::first(now, offset));
        show(conn, &s, now, offset)
    })
}

fn set(ctx: &Ctx<'_>, p: &SetParams) -> Result<Briefs, RpcError> {
    let at = match &p.at {
        Some(text) => Some(when::minutes(text).ok_or_else(|| {
            RpcError::invalid_params(format!("`{text}` is not a time of day"))
                .hint("Give it on the 24-hour clock, such as `08:00`.")
        })?),
        None => None,
    };
    let now = kernel::now_ms();
    ctx.kernel.write(|w| {
        let offset = clock::offset(w.conn(), now)?.unwrap_or(0);
        let had = read(w.conn())?.unwrap_or_else(|| when::first(now, offset));
        let s = when::changed(&had, p.on, at, now, offset);
        write(w.conn(), &s)?;
        show(w.conn(), &s, now, offset)
    })
}

/// Look, and post what there is to say. `morning` when it is the day's own:
/// then the day is settled, said or not.
fn post(
    kernel: &Kernel,
    board: &Board,
    s: &State,
    now: i64,
    offset: i32,
    morning: bool,
) -> Result<Option<Brief>, RpcError> {
    let found = gather(
        kernel,
        board,
        &Look {
            now_ms: now,
            offset,
            night_ms: when::night(s, now, offset),
            told: &s.told,
        },
    )?;
    let made = brief::compose(
        when::day(now, offset),
        now,
        &when::span(s, now, offset, !morning),
        found.entries,
    );
    kernel.write(|w| {
        // Read again: its person may have changed it meanwhile.
        let mut s = read(w.conn())?.unwrap_or_else(|| s.clone());
        if morning && when::due(&s, now, offset) != Due::Now {
            return Ok(None);
        }
        if let Some(b) = &made {
            let c = manager_for(w, &Scope::Main, None)?;
            let refs = LineRefs {
                kind: brief::ROLE.into(),
                brief: Some(Box::new(b.clone())),
                ..LineRefs::default()
            };
            let text = brief::text(b);
            say_with(w, &c.id, None, brief::ROLE, &text, false, Some(&refs))?;
        }
        if morning {
            s.settle(now, offset, made.clone(), found.told);
        } else {
            s.tell(made.clone(), found.told);
        }
        write(w.conn(), &s)?;
        Ok(made)
    })
}

/// How long to look around after a start or a wake, or
/// `DISPATCH_BRIEF_SETTLE_MS` when set (tests).
fn settle_ms() -> i64 {
    std::env::var("DISPATCH_BRIEF_SETTLE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(when::SETTLE_MS)
}

/// One tick of the worker: post today's brief if it is due.
pub fn tick(kernel: &Kernel, board: &Board, awake: &mut Awake) -> Result<(), RpcError> {
    let now = kernel::now_ms();
    let settled = awake.look(now, settle_ms());
    match kernel.read(|conn| clock::offset(conn, now))? {
        Some(offset) => at(kernel, board, now, offset, settled).inspect_err(|_| awake.again()),
        None => Ok(()),
    }
}

/// [`tick`], at `now` in a place `offset` seconds from UTC.
fn at(
    kernel: &Kernel,
    board: &Board,
    now: i64,
    offset: i32,
    settled: bool,
) -> Result<(), RpcError> {
    let (s, willing) = kernel.read(|conn| Ok((read(conn)?, super::grants::willing(conn)?)))?;
    let Some(s) = s else {
        return kernel.write(|w| write(w.conn(), &when::first(now, offset)));
    };
    let skip = |looked: bool| {
        kernel.write(|w| {
            let mut s = read(w.conn())?.unwrap_or_else(|| s.clone());
            s.day = Some(when::day(now, offset));
            if looked {
                s.looked_ms = now;
            }
            write(w.conn(), &s)
        })
    };
    match when::due(&s, now, offset) {
        Due::Not => Ok(()),
        // Off means off: what happens meanwhile is not saved up.
        _ if !willing => skip(true),
        Due::Missed => skip(false),
        Due::Now if !settled => Ok(()),
        Due::Now => post(kernel, board, &s, now, offset, true).map(|_| ()),
    }
}

/// The settings as a person reads them in a terminal.
fn render(v: &Value) -> String {
    let mut at = v["at"].as_str().unwrap_or("").to_owned();
    if let Some(zone) = v["zone"].as_str() {
        at = format!("{at} ({zone})");
    }
    let mut out = if v["on"] == false {
        "The morning brief is off. `overseer brief set --on true` turns it on.".to_owned()
    } else {
        format!("The morning brief comes at {at}, when there is something to say.")
    };
    if let Some(said) = v["latest"]["headline"].as_str() {
        let day = v["latest"]["day"].as_str().unwrap_or("");
        out = format!("{out}\nLast one, {day}: {said}");
    }
    out
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add(
        method(
            "overseer.brief.get",
            "The morning brief: whether it comes and at what time, when the next one does, \
             and the last one posted. It says what needs you, what failed or got stuck and \
             what merged overnight, as a line in Main's conversation. The core writes it, so \
             it costs nothing.",
            |ctx, _: NoParams| get(ctx),
        )
        .render(render)
        .access(Access::Overseer),
    );
    table.add(
        method(
            "overseer.brief.set",
            "Move the morning brief to another time, or turn it off or on.\n\nIt comes once a \
             day at that time, and not at all on a morning with nothing to say. A machine \
             asleep then posts it on waking, up to six hours late; after that the next one \
             covers the day. When the new time has passed today, it starts tomorrow.",
            |ctx, p: SetParams| set(ctx, &p),
        )
        .render(render),
    );
    let b = board.clone();
    table.add(method(
        "overseer.brief.now",
        "Post a brief now, whatever the time and whether it is on. The morning's still \
         comes. Answers no `brief` when there is nothing to say.",
        move |ctx, _: NoParams| {
            let now = kernel::now_ms();
            let (s, offset) = ctx.kernel.read(|conn| {
                let offset = clock::offset(conn, now)?.unwrap_or(0);
                let s = read(conn)?.unwrap_or_else(|| when::first(now, offset));
                Ok((s, offset))
            })?;
            Ok(Posted {
                brief: post(ctx.kernel, &b, &s, now, offset, false)?,
            })
        },
    ));
}

#[cfg(test)]
#[path = "brief_api_tests.rs"]
mod tests;
