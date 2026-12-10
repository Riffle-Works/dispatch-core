//! Follow-ups from runs, without the agent calling anything: each pass of
//! the Overseer's sweep reads the run log's final messages it has not seen
//! and captures from each, for the run's working session.

use kernel::Kernel;
use kernel::rpc::RpcError;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use super::api::capture_in;
use super::store;

/// The watermark's name in `followup_scan`.
const RUNS: &str = "run_entries";
/// The most log entries one pass reads.
const BATCH: i64 = 500;

/// A run's final message from a phase where its agent worked (not a
/// separate reviewer), with the session that wrote it.
struct Result_ {
    run: String,
    session: Option<String>,
    text: String,
}

fn working_session(conn: &Connection, run: &str) -> Result<Option<String>, RpcError> {
    Ok(conn
        .query_row(
            "SELECT session FROM run_sessions WHERE run = ?1 AND phase != 'review'
             ORDER BY rowid DESC LIMIT 1",
            [run],
            |r| r.get(0),
        )
        .optional()?)
}

/// The final messages logged after `after`, and the new watermark.
fn results_after(conn: &Connection, after: i64) -> Result<(Vec<Result_>, i64), RpcError> {
    let mut stmt = conn.prepare(
        "SELECT rowid, run, data FROM run_entries WHERE rowid > ?1 ORDER BY rowid LIMIT ?2",
    )?;
    let rows: Vec<(i64, String, String)> = stmt
        .query_map([after, BATCH], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let mark = rows.last().map_or(after, |r| r.0);
    let mut out = Vec::new();
    for (_, run, data) in rows {
        let Ok(entry) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        let worked = matches!(entry["phase"].as_str(), Some("work" | "fix" | "answer"));
        if entry["kind"] != "result" || !worked {
            continue;
        }
        let Some(text) = entry["text"].as_str() else {
            continue;
        };
        out.push(Result_ {
            session: working_session(conn, &run)?,
            run,
            text: text.to_owned(),
        });
    }
    Ok((out, mark))
}

/// One pass. The first pass on a machine only sets the watermark: runs
/// that finished before follow-ups existed file nothing.
pub fn sweep(kernel: &Kernel) -> Result<(), RpcError> {
    kernel.write(|w| {
        let first = w
            .conn()
            .query_row(
                "SELECT 1 FROM followup_scan WHERE name = ?1",
                [RUNS],
                |_| Ok(()),
            )
            .optional()?
            .is_none();
        if first {
            let top: i64 =
                w.conn()
                    .query_row("SELECT COALESCE(MAX(rowid), 0) FROM run_entries", [], |r| {
                        r.get(0)
                    })?;
            return store::set_mark(w.conn(), RUNS, top);
        }
        let (results, mark) = results_after(w.conn(), store::mark(w.conn(), RUNS)?)?;
        for r in results {
            if let Some(session) = r.session {
                capture_in(w, &session, Some(&r.run), &r.text)?;
            }
        }
        store::set_mark(w.conn(), RUNS, mark)
    })
}
