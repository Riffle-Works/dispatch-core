//! Whose clock this core goes by when it speaks to its person of a time of
//! day: this machine's own, or, on a server a Mac of theirs set up
//! (`cloud add`), that Mac's. Servers mostly keep UTC, where eight in the
//! morning may be three at night for the person asleep in Detroit.
//!
//! The Mac says its time zone each time it reaches the server
//! (`links::clock`), and the server goes by the last it heard, so the clock
//! moves when the person travels and holds while the Mac is closed.

use std::sync::Mutex;

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Made when first written and not a migration, so an older core still
/// opens the database.
const TABLE: &str = "CREATE TABLE IF NOT EXISTS person_clock (
    only INTEGER PRIMARY KEY CHECK (only = 1),
    zone TEXT,
    offset_seconds INTEGER NOT NULL
);";

/// No place on Earth is further from UTC than this.
const FURTHEST: i32 = 14 * 3600;
/// How long an offset read from the system is good for.
const FRESH_MS: i64 = 600_000;

/// A clock on another machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Clock {
    /// Its time zone, such as `America/Detroit`, when it knows the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// How far it is from UTC now, in seconds: for a machine that does not
    /// know the zone.
    pub offset_seconds: i32,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Heard {
    /// Whether this core went by another clock until now.
    changed: bool,
}

/// Whether `name` could be a time zone's: `America/Indiana/Knox`, `Etc/GMT+5`.
fn is_zone(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c))
}

fn check(c: &Clock) -> Result<(), RpcError> {
    if let Some(zone) = c.zone.as_deref().filter(|z| !is_zone(z)) {
        return Err(RpcError::invalid_params(format!(
            "`{zone}` is not a time zone"
        )));
    }
    if c.offset_seconds.abs() > FURTHEST {
        return Err(RpcError::invalid_params(format!(
            "no clock is {} seconds from UTC",
            c.offset_seconds
        )));
    }
    Ok(())
}

/// The clock this core was told of, if any.
pub fn told(conn: &Connection) -> Result<Option<Clock>, RpcError> {
    let there: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'person_clock')",
        [],
        |r| r.get(0),
    )?;
    if !there {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT zone, offset_seconds FROM person_clock WHERE only = 1",
            [],
            |r| {
                Ok(Clock {
                    zone: r.get(0)?,
                    offset_seconds: r.get(1)?,
                })
            },
        )
        .optional()?)
}

/// The offset from UTC of `zone`, or of this machine's own clock, read at
/// most every ten minutes.
fn system_offset(zone: Option<&str>, now_ms: i64) -> Option<i32> {
    type Seen = Vec<(Option<String>, i64, Option<i32>)>;
    static SEEN: Mutex<Seen> = Mutex::new(Vec::new());
    let mut seen = SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    seen.retain(|(_, at, _)| (0..FRESH_MS).contains(&(now_ms - at)));
    if let Some((.., offset)) = seen.iter().find(|(z, ..)| z.as_deref() == zone) {
        return *offset;
    }
    let offset = crate::platform::utc_offset(zone);
    seen.push((zone.map(str::to_owned), now_ms, offset));
    offset
}

/// This core's person's offset from UTC at `now_ms`, in seconds; `None`
/// when no clock here says.
///
/// A zone is read from this system, which knows when its summer time
/// starts. Where it does not know the zone (a container without zone files)
/// the offset last told holds until it is told again.
pub fn offset(conn: &Connection, now_ms: i64) -> Result<Option<i32>, RpcError> {
    Ok(match told(conn)? {
        None => system_offset(None, now_ms),
        Some(c) => c
            .zone
            .as_deref()
            .and_then(|zone| system_offset(Some(zone), now_ms))
            .or(Some(c.offset_seconds)),
    })
}

/// This machine's own clock, to tell another; `None` when the system does
/// not say.
pub fn here(now_ms: i64) -> Option<Clock> {
    Some(Clock {
        offset_seconds: system_offset(None, now_ms)?,
        zone: crate::platform::zone_name().filter(|z| is_zone(z)),
    })
}

fn hear(ctx: &Ctx<'_>, c: &Clock) -> Result<Heard, RpcError> {
    check(c)?;
    ctx.kernel.write(|w| {
        if told(w.conn())?.as_ref() == Some(c) {
            return Ok(Heard { changed: false });
        }
        w.conn().execute_batch(TABLE)?;
        w.conn().execute(
            "INSERT OR REPLACE INTO person_clock (only, zone, offset_seconds) VALUES (1, ?1, ?2)",
            (&c.zone, c.offset_seconds),
        )?;
        Ok(Heard { changed: true })
    })
}

pub fn register(table: &mut MethodTable) {
    table.add(method(
        "link.clock",
        "For the machine that set this one up: the time zone its person is in.\n\nThis core \
         then goes by that clock, not its own, for the morning brief and for when usage \
         resets. It keeps the last one it was told.",
        |ctx, c: Clock| hear(ctx, &c),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_is_a_name_and_never_a_path() {
        for good in [
            "America/Detroit",
            "America/Indiana/Knox",
            "UTC",
            "Etc/GMT+5",
        ] {
            assert!(is_zone(good), "{good}");
        }
        for bad in ["", "/etc/passwd", "../../etc", "America/../x", "a b", "-x"] {
            assert!(!is_zone(bad), "{bad}");
        }
        let far = |offset_seconds| Clock {
            zone: None,
            offset_seconds,
        };
        assert!(check(&far(14 * 3600)).is_ok());
        assert!(check(&far(-15 * 3600)).is_err());
    }

    #[test]
    fn what_this_machine_says_of_its_clock_is_what_it_takes() {
        if let Some(mine) = here(0) {
            check(&mine).unwrap();
        }
    }
}
