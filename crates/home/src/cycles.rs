//! Cycles: the `cycle` collection per project, and the schedule that makes
//! them. A project turns cycles on with a `cycles:` block in its
//! `.dispatch/config.yml`; the core's daily timer then creates the current
//! cycle and the upcoming ones, closes those that ended, and rolls their
//! unfinished tasks into the next. `plan` decides all of that from values.
//!
//! A cycle is `{number, start, end, name?, description?, closed?,
//! rolledOver?}`; `start` and `end` are calendar days (`YYYY-MM-DD`), both
//! inside the cycle. A task is in a cycle when its `cycle` field holds the
//! cycle's number.
//!
//! Owned by lane H (H1, H2) of `docs/plans/2026-12-06-linear-parity.md`.

mod schedule;
pub mod stats;

use serde_json::{Map, Value};

use crate::collection::{At, Change, Item, Kind, Refuse, basic};
use crate::rules::Board;

pub use schedule::{Plan, Schedule, Span, day, iso, plan, today};
/// The calendar types cycles are made of, for the core's methods.
pub use time::{Date, Duration, Weekday};

/// The highest cycle number, so the next one's never overflows.
const MAX_NUMBER: u64 = 1_000_000;

pub const KINDS: &[Kind] = &[Kind {
    name: "cycle",
    lane: "H",
    decide,
}];

fn decide(at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    let change = basic(current, op, shape)?;
    if let Change::Put(value) = &change {
        fits(at, value)?;
    }
    Ok(change)
}

/// A cycle's value on its own: a number, and a start no later than its end.
fn shape(v: &Map<String, Value>) -> Result<(), Refuse> {
    let number = v.get("number").and_then(Value::as_u64).unwrap_or(0);
    if !(1..=MAX_NUMBER).contains(&number) {
        return Err(Refuse::invalid(format!(
            "a cycle needs a number from 1 to {MAX_NUMBER}"
        )));
    }
    let date = |key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .and_then(day)
            .ok_or_else(|| Refuse::invalid(format!("a cycle's {key} is a day, such as 2026-12-07")))
    };
    if date("start")? > date("end")? {
        return Err(Refuse::invalid("a cycle ends on or after its start"));
    }
    for key in ["name", "description"] {
        if v.get(key).is_some_and(|x| !x.is_string() && !x.is_null()) {
            return Err(Refuse::invalid(format!("a cycle's {key} is text")));
        }
    }
    if v.get("closed")
        .is_some_and(|x| !x.is_boolean() && !x.is_null())
    {
        return Err(Refuse::invalid("a cycle's closed is true or false"));
    }
    Ok(())
}

/// A cycle against the others: its number is its own and its days overlap
/// no other cycle's.
fn fits(at: &At<'_>, value: &Value) -> Result<(), Refuse> {
    let span = Span::of(value).ok_or_else(|| Refuse::invalid("not a cycle"))?;
    for (id, item) in at.others() {
        let Some(other) = Span::of(&item.value) else {
            continue;
        };
        if other.number == span.number {
            return Err(Refuse::conflict(format!(
                "cycle {} is already `{id}`",
                span.number
            )));
        }
        if other.start <= span.end && span.start <= other.end {
            return Err(Refuse::conflict(format!(
                "cycle {} overlaps cycle {}",
                span.number, other.number
            )));
        }
    }
    Ok(())
}

/// Every live cycle, by id.
pub fn live(board: &Board) -> impl Iterator<Item = (&str, &Item)> {
    board
        .collections
        .get("cycle")
        .into_iter()
        .flatten()
        .filter(|(_, item)| !item.removed)
        .map(|(id, item)| (id.as_str(), item))
}

/// The id a cycle's number is kept under. The same on every core, so two
/// timers creating one cycle agree.
pub fn id_of(number: u64) -> String {
    format!("cy-{number}")
}
