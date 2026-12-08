//! A person's own records (personal views, favourites): kept in this
//! machine's database, never in a project's line (decision 3 of the plan),
//! and carried to the person's other machines over the links.
//!
//! Each record carries when it last changed. Two machines that both
//! changed one keep the later change (`newer`); a removal is a tombstone so
//! it travels too. A change is pushed to every other machine of the
//! person's that is up; `personal.sync` pulls what a machine missed while
//! it was away. Records never go to a Dispatch server.

use kernel::methods::{Ctx, MethodTable, event, method};
use kernel::rpc::RpcError;
use kernel::store::Migration;
use rusqlite::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::links::Links;
use crate::methods::task::board::Board;

pub const MIGRATIONS: &[Migration] = &[Migration {
    id: "personal/0001-records",
    sql: "CREATE TABLE personal_records (
              kind TEXT NOT NULL,
              id TEXT NOT NULL,
              value TEXT NOT NULL,
              updated_ms INTEGER NOT NULL,
              removed INTEGER NOT NULL,
              PRIMARY KEY (kind, id)
          );",
}];

/// One personal record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    /// `view` or `favorite`.
    pub kind: String,
    pub id: String,
    pub value: Value,
    /// When it last changed, on the machine that changed it.
    pub updated_ms: i64,
    #[serde(default)]
    pub removed: bool,
}

/// Whether `theirs` should replace `mine`: it is later, or as late and
/// greater, so every machine settles on the same one.
pub fn newer(mine: Option<&Record>, theirs: &Record) -> bool {
    let Some(mine) = mine else { return true };
    (theirs.updated_ms, theirs.removed, theirs.value.to_string())
        > (mine.updated_ms, mine.removed, mine.value.to_string())
}

pub fn get(conn: &Connection, kind: &str, id: &str) -> Result<Option<Record>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT value, updated_ms, removed FROM personal_records WHERE kind = ?1 AND id = ?2",
            (kind, id),
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?
        .map(|(value, updated_ms, removed)| Record {
            kind: kind.to_owned(),
            id: id.to_owned(),
            value: serde_json::from_str(&value).unwrap_or(Value::Null),
            updated_ms,
            removed,
        }))
}

/// Every record of `kind`, tombstones too when `removed`.
pub fn all(conn: &Connection, kind: &str, removed: bool) -> Result<Vec<Record>, RpcError> {
    let mut stmt = conn.prepare(
        "SELECT id, value, updated_ms, removed FROM personal_records
         WHERE kind = ?1 AND (?2 OR removed = 0) ORDER BY id",
    )?;
    let rows = stmt.query_map((kind, removed), |r| {
        Ok(Record {
            kind: kind.to_owned(),
            id: r.get(0)?,
            value: serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or(Value::Null),
            updated_ms: r.get(2)?,
            removed: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Store `record` when it is newer than what is held, and announce it.
/// Answers whether it was stored.
pub fn merge(w: &mut kernel::Write<'_>, record: &Record) -> Result<bool, RpcError> {
    let mine = get(w.conn(), &record.kind, &record.id)?;
    if !newer(mine.as_ref(), record) {
        return Ok(false);
    }
    w.conn().execute(
        "INSERT INTO personal_records (kind, id, value, updated_ms, removed)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (kind, id) DO UPDATE SET value = excluded.value,
             updated_ms = excluded.updated_ms, removed = excluded.removed",
        (
            &record.kind,
            &record.id,
            record.value.to_string(),
            record.updated_ms,
            record.removed,
        ),
    )?;
    w.emit("personal.changed", record)?;
    Ok(true)
}

/// Change a record here and push it to the person's other machines. A
/// change made here always wins over what this machine holds: it is
/// stamped at least a millisecond after it.
pub fn save(board: &Board, ctx: &Ctx<'_>, record: Record) -> Result<Record, RpcError> {
    let record = ctx.kernel.write(|w| {
        let mut record = record;
        if let Some(held) = get(w.conn(), &record.kind, &record.id)? {
            record.updated_ms = record.updated_ms.max(held.updated_ms + 1);
        }
        merge(w, &record)?;
        Ok(record)
    })?;
    push(&board.links, ctx, std::slice::from_ref(&record));
    Ok(record)
}

/// This person's other machines that are up now: linked cores that
/// reported a machine id. A Dispatch server never reports one, so personal
/// records never reach one.
fn machines(links: &Links, ctx: &Ctx<'_>) -> Vec<String> {
    let names: Vec<String> = ctx
        .kernel
        .read(|conn| {
            let mut stmt = conn.prepare("SELECT name FROM machines ORDER BY name")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .unwrap_or_default();
    let servers = links.servers();
    names
        .into_iter()
        .filter(|name| !servers.contains_key(name))
        .filter(|name| {
            let status = links.status(name);
            status.state == "up" && status.machine_id.is_some()
        })
        .collect()
}

/// Send `records` to every other machine that is up. One that does not take
/// them gets them at its next `personal.sync`.
fn push(links: &Links, ctx: &Ctx<'_>, records: &[Record]) -> Vec<String> {
    let mut missed = Vec::new();
    for name in machines(links, ctx) {
        if links
            .call(&name, "personal.merge", json!({ "records": records }))
            .is_err()
        {
            missed.push(name);
        }
    }
    missed
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RecordsParams {
    /// Only these kinds; default all.
    kinds: Option<Vec<String>>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Records {
    /// Tombstones included.
    records: Vec<Record>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MergeParams {
    records: Vec<Record>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Merged {
    /// How many were newer than what this machine held.
    applied: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Debug, Serialize, JsonSchema)]
struct Synced {
    /// The machines records were exchanged with.
    machines: Vec<String>,
    /// How many records from them were newer here.
    pulled: usize,
    /// Machines that were up but did not answer.
    unreachable: Vec<String>,
}

pub const KINDS: &[&str] = &["view", "favorite"];

fn records(conn: &Connection, kinds: &[String]) -> Result<Vec<Record>, RpcError> {
    let mut out = Vec::new();
    for kind in kinds {
        out.extend(all(conn, kind, true)?);
    }
    Ok(out)
}

fn sync(board: &Board, ctx: &Ctx<'_>) -> Result<Synced, RpcError> {
    let kinds: Vec<String> = KINDS.iter().map(|k| (*k).to_owned()).collect();
    let mut synced = Synced {
        machines: Vec::new(),
        pulled: 0,
        unreachable: Vec::new(),
    };
    for name in machines(&board.links, ctx) {
        let Ok(theirs) = board
            .links
            .call(&name, "personal.records", json!({ "kinds": kinds }))
        else {
            synced.unreachable.push(name);
            continue;
        };
        let theirs: Vec<Record> =
            serde_json::from_value(theirs["records"].clone()).unwrap_or_default();
        synced.pulled += ctx.kernel.write(|w| {
            let mut n = 0;
            for r in theirs.iter().filter(|r| KINDS.contains(&r.kind.as_str())) {
                n += usize::from(merge(w, r)?);
            }
            Ok(n)
        })?;
        let mine = ctx.kernel.read(|conn| records(conn, &kinds))?;
        if board
            .links
            .call(&name, "personal.merge", json!({ "records": mine }))
            .is_err()
        {
            synced.unreachable.push(name);
            continue;
        }
        synced.machines.push(name);
    }
    Ok(synced)
}

/// The store's tables, its event, and the methods machines exchange records
/// with. All are the operator's: never a session's or a phone's.
pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(MIGRATIONS);
    table.add_event(event::<Record>(
        "personal.changed",
        "One of your personal records (a view, a favourite) changed here or arrived from \
         another of your machines.",
        "Replace the record {kind, id}; drop it when `removed`.",
    ));
    table.add(method(
        "personal.records",
        "Your personal records on this machine, removals too: what another of your machines \
         pulls.",
        |ctx, p: RecordsParams| {
            let kinds = p
                .kinds
                .unwrap_or_else(|| KINDS.iter().map(|k| (*k).to_owned()).collect());
            Ok(Records {
                records: ctx.kernel.read(|conn| records(conn, &kinds))?,
            })
        },
    ));
    table.add(method(
        "personal.merge",
        "Take personal records from another of your machines, keeping the later of each.",
        |ctx, p: MergeParams| {
            for r in &p.records {
                if !KINDS.contains(&r.kind.as_str()) {
                    return Err(RpcError::invalid_params(format!(
                        "no personal records of kind `{}`",
                        r.kind
                    )));
                }
            }
            let applied = ctx.kernel.write(|w| {
                let mut n = 0;
                for r in &p.records {
                    n += usize::from(merge(w, r)?);
                }
                Ok(n)
            })?;
            Ok(Merged { applied })
        },
    ));
    let b = board.clone();
    table.add(
        method(
            "personal.sync",
            "Exchange personal views and favourites with your other machines that are up now.",
            move |ctx, _: NoParams| sync(&b, ctx),
        )
        .render(|v| {
            format!(
                "Synced with {} machine(s); {} record(s) were newer there.",
                v["machines"].as_array().map_or(0, Vec::len),
                v["pulled"]
            )
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(ms: i64, value: Value) -> Record {
        Record {
            kind: "favorite".into(),
            id: "f".into(),
            value,
            updated_ms: ms,
            removed: false,
        }
    }

    #[test]
    fn the_later_change_wins_and_ties_settle_the_same_everywhere() {
        let a = rec(10, json!({ "n": 1 }));
        let b = rec(20, json!({ "n": 2 }));
        assert!(newer(None, &a));
        assert!(newer(Some(&a), &b));
        assert!(!newer(Some(&b), &a));
        assert!(!newer(Some(&a), &a));
        let c = rec(20, json!({ "n": 3 }));
        assert_ne!(newer(Some(&b), &c), newer(Some(&c), &b));
        let gone = Record {
            removed: true,
            ..b.clone()
        };
        assert!(newer(Some(&b), &gone));
    }
}
