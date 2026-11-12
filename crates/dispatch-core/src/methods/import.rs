//! `project.import`: copy a project's board from today's Dispatch.
//!
//! Today's Dispatch keeps a project's tasks in `.dispatch/dispatch.db`
//! (SQLite, when `.dispatch/storage.json` says so) or as Markdown files with
//! YAML frontmatter under `.dispatch/tasks/`. Field names already match, so
//! each task becomes one create, and its comments, findings and ledger
//! entries become appends. Every command's id is derived from the source
//! row, so importing twice changes nothing the second time. The source is
//! opened read-only.

use std::path::Path;

use home::Command;
use home::model::{Fields, canonical_status};
use rusqlite::{Connection, OpenFlags};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use kernel::rpc::RpcError;

/// What an import copied.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    /// `sqlite` or `files`.
    pub source: String,
    pub tasks: usize,
    pub comments: usize,
    pub findings: usize,
    pub ledger: usize,
    /// Records this phase cannot attach to a task (run evidence, keyed by
    /// run), counted so nothing is dropped silently.
    pub skipped: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ImportParams {
    /// The project to import into (its id, name or folder).
    pub project: String,
    /// The folder to read `.dispatch/` from. Defaults to the project's own.
    pub from: Option<String>,
}

/// One command to submit, with the id that makes it idempotent.
pub type Step = (String, Command);

fn read_err(what: &str, err: &dyn std::fmt::Display) -> RpcError {
    RpcError::invalid_params(format!("cannot read {what}: {err}"))
}

/// Read every command an import of `folder` would submit.
pub fn plan(folder: &Path) -> Result<(Imported, Vec<Step>), RpcError> {
    let dot = folder.join(".dispatch");
    let backend = std::fs::read_to_string(dot.join("storage.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["backend"].as_str().map(str::to_owned));
    let db = dot.join("dispatch.db");
    if backend.as_deref() == Some("sqlite")
        || (backend.is_none() && db.exists() && !dot.join("tasks").exists())
    {
        from_sqlite(&db)
    } else if dot.join("tasks").is_dir() {
        from_files(&dot.join("tasks"))
    } else {
        Err(
            RpcError::not_found(format!("no Dispatch board in {}", dot.display()))
                .hint("Pass --from with the folder that holds `.dispatch/`."),
        )
    }
}

/// A JSON column (`["a","b"]` or `null`) as a value.
fn json_column(raw: Option<String>) -> Value {
    raw.and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

fn text_or_null(raw: Option<String>) -> Value {
    raw.map_or(Value::Null, Value::from)
}

fn list_or_empty(v: Value) -> Value {
    if v.is_array() {
        v
    } else {
        Value::Array(vec![])
    }
}

/// The kinds and statuses of older boards, in today's words.
fn normalize(fields: &mut Fields) {
    if fields.get("kind").and_then(Value::as_str) == Some("epic") {
        fields.insert("kind".into(), json!("milestone"));
    }
    if let Some(status) = fields.get("status").and_then(Value::as_str) {
        let canonical = canonical_status(status).to_owned();
        fields.insert("status".into(), Value::from(canonical));
    }
}

fn from_sqlite(db: &Path) -> Result<(Imported, Vec<Step>), RpcError> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| read_err(&db.display().to_string(), &e))?;
    let mut out = Imported {
        source: "sqlite".into(),
        ..Imported::default()
    };
    let mut steps = Vec::new();
    let columns: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(tasks)")?;
        stmt.query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<_, _>>()?
    };
    let col = |name: &str| columns.iter().any(|c| c == name);
    let opt = |name: &str| {
        if col(name) {
            name.to_owned()
        } else {
            format!("NULL AS {name}")
        }
    };
    let sql = format!(
        "SELECT id, title, status, kind, parent, milestone, blocked_by, labels, priority, assignee,
                created, updated, external, self_review, {}, writes, risk, model, archived_at,
                exercised, derived_from, body, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}
         FROM tasks ORDER BY created, id",
        opt("fix_loop"),
        opt("attachments"),
        opt("estimate"),
        opt("due_date"),
        opt("start_date"),
        opt("cycle"),
        opt("related_to"),
        opt("duplicate_of"),
        opt("initiatives"),
        opt("creator"),
        opt("color"),
        opt("icon"),
        opt("sort_order"),
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], task_row)?;
    for row in rows {
        let (id, mut fields) = row?;
        normalize(&mut fields);
        steps.push((format!("import:task:{id}"), Command::Create { id, fields }));
        out.tasks += 1;
    }

    records(&conn, &mut out, &mut steps)?;
    Ok((out, steps))
}

/// Comments, findings and ledger entries, as appends; run evidence is
/// counted as skipped.
fn records(conn: &Connection, out: &mut Imported, steps: &mut Vec<Step>) -> Result<(), RpcError> {
    let has = |table: &str| -> bool {
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            [table],
            |_| Ok(()),
        )
        .is_ok()
    };
    if has("comments") {
        let mut stmt = conn.prepare(
            "SELECT id, task_id, author, body, created, parent_id FROM comments ORDER BY created, id",
        )?;
        let rows = stmt.query_map([], |r| {
            let entry = json!({
                "id": r.get::<_, String>(0)?,
                "author": r.get::<_, String>(2)?,
                "body": r.get::<_, String>(3)?,
                "created": r.get::<_, String>(4)?,
                "parentId": r.get::<_, Option<String>>(5)?,
            });
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, entry))
        })?;
        for row in rows {
            let (cid, task, entry) = row?;
            steps.push((
                format!("import:comment:{cid}"),
                Command::Append {
                    id: task,
                    kind: "comment".into(),
                    entry,
                },
            ));
            out.comments += 1;
        }
    }
    if has("findings") {
        let (kept, orphans) = rows_as_records(conn, "findings", "task_id", "finding", steps)?;
        out.findings += kept;
        out.skipped += orphans;
    }
    if has("ledger_entries") {
        let task = "coalesce(source_task_id, milestone_id)";
        let (kept, orphans) = rows_as_records(conn, "ledger_entries", task, "ledger", steps)?;
        out.ledger += kept;
        out.skipped += orphans;
    }
    if has("evidence") {
        out.skipped +=
            usize::try_from(
                conn.query_row("SELECT count(*) FROM evidence", [], |r| r.get::<_, i64>(0))?,
            )
            .unwrap_or(0);
    }
    Ok(())
}

/// One row of today's `tasks` table, in the column order `from_sqlite`
/// selects, as an id and fields in today's names.
fn task_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Fields)> {
    let mut f = Fields::new();
    let id: String = r.get(0)?;
    f.insert("title".into(), Value::from(r.get::<_, String>(1)?));
    f.insert("status".into(), Value::from(r.get::<_, String>(2)?));
    f.insert("kind".into(), Value::from(r.get::<_, String>(3)?));
    f.insert("parent".into(), text_or_null(r.get(4)?));
    f.insert("milestone".into(), text_or_null(r.get(5)?));
    f.insert("blockedBy".into(), list_or_empty(json_column(r.get(6)?)));
    f.insert("labels".into(), list_or_empty(json_column(r.get(7)?)));
    f.insert("priority".into(), Value::from(r.get::<_, String>(8)?));
    f.insert("assignee".into(), Value::from(r.get::<_, String>(9)?));
    f.insert("created".into(), Value::from(r.get::<_, String>(10)?));
    f.insert("updated".into(), Value::from(r.get::<_, String>(11)?));
    f.insert("external".into(), text_or_null(r.get(12)?));
    f.insert("selfReview".into(), Value::from(r.get::<_, i64>(13)? != 0));
    if let Some(fix) = r.get::<_, Option<i64>>(14)? {
        f.insert("fixLoop".into(), Value::from(fix != 0));
    }
    f.insert("writes".into(), list_or_empty(json_column(r.get(15)?)));
    f.insert("risk".into(), Value::from(r.get::<_, String>(16)?));
    f.insert("model".into(), text_or_null(r.get(17)?));
    if let Some(at) = r.get::<_, Option<String>>(18)? {
        f.insert("archivedAt".into(), Value::from(at));
    }
    f.insert("exercised".into(), Value::from(r.get::<_, i64>(19)? != 0));
    if let Some(from) = r.get::<_, Option<String>>(20)? {
        f.insert("derivedFrom".into(), Value::from(from));
    }
    f.insert("body".into(), Value::from(r.get::<_, String>(21)?));
    let attachments = json_column(r.get(22)?);
    if !attachments.is_null() {
        f.insert("attachments".into(), attachments);
    }
    f.insert(
        "estimate".into(),
        r.get::<_, Option<f64>>(23)?
            .map_or(Value::Null, Value::from),
    );
    f.insert("dueDate".into(), text_or_null(r.get(24)?));
    f.insert("startDate".into(), text_or_null(r.get(25)?));
    f.insert("cycle".into(), json_column(r.get(26)?));
    f.insert("relatedTo".into(), list_or_empty(json_column(r.get(27)?)));
    f.insert("duplicateOf".into(), text_or_null(r.get(28)?));
    f.insert("initiatives".into(), list_or_empty(json_column(r.get(29)?)));
    f.insert("creator".into(), text_or_null(r.get(30)?));
    f.insert("color".into(), text_or_null(r.get(31)?));
    f.insert("icon".into(), text_or_null(r.get(32)?));
    f.insert(
        "sortOrder".into(),
        r.get::<_, Option<f64>>(33)?
            .map_or(Value::Null, Value::from),
    );
    Ok((id, f))
}

/// Every row of `table` as a record of `kind` on the task `task_expr` names,
/// keeping each row's columns as the record's fields. Returns how many were
/// planned and how many name no task at all (counted, not dropped quietly).
fn rows_as_records(
    conn: &Connection,
    table: &str,
    task_expr: &str,
    kind: &str,
    steps: &mut Vec<Step>,
) -> Result<(usize, usize), RpcError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {task_expr} AS dispatch_task, * FROM {table} ORDER BY rowid"
    ))?;
    let names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    let rows = stmt.query_map([], |r| {
        let mut entry = Map::new();
        for (i, name) in names.iter().enumerate().skip(1) {
            let value = match r.get_ref(i)? {
                rusqlite::types::ValueRef::Null => Value::Null,
                rusqlite::types::ValueRef::Integer(n) => Value::from(n),
                rusqlite::types::ValueRef::Real(x) => Value::from(x),
                rusqlite::types::ValueRef::Text(t) => {
                    Value::from(String::from_utf8_lossy(t).into_owned())
                }
                rusqlite::types::ValueRef::Blob(_) => continue,
            };
            entry.insert(camel(name), value);
        }
        Ok((r.get::<_, Option<String>>(0)?, Value::Object(entry)))
    })?;
    let mut count = 0;
    let mut orphans = 0;
    for row in rows {
        let (task, entry) = row?;
        let Some(task) = task else {
            orphans += 1;
            continue;
        };
        let key = entry["id"]
            .as_str()
            .map_or_else(|| count.to_string(), str::to_owned);
        steps.push((
            format!("import:{kind}:{key}"),
            Command::Append {
                id: task,
                kind: kind.into(),
                entry,
            },
        ));
        count += 1;
    }
    Ok((count, orphans))
}

/// `blocked-by` or `blocked_by` → `blockedBy`.
fn camel(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '_' || c == '-' {
            upper = true;
        } else if upper {
            out.push(c.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn from_files(dir: &Path) -> Result<(Imported, Vec<Step>), RpcError> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| read_err(&dir.display().to_string(), &e))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    paths.sort();
    let mut out = Imported {
        source: "files".into(),
        ..Imported::default()
    };
    let mut steps = Vec::new();
    for path in paths {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| read_err(&path.display().to_string(), &e))?;
        let (id, fields) =
            parse_task_file(&text).map_err(|e| read_err(&path.display().to_string(), &e))?;
        steps.push((format!("import:task:{id}"), Command::Create { id, fields }));
        out.tasks += 1;
    }
    Ok((out, steps))
}

/// A task file: YAML frontmatter between `---` lines, then the body.
pub fn parse_task_file(text: &str) -> Result<(String, Fields), String> {
    let rest = text.strip_prefix("---\n").ok_or("no frontmatter")?;
    let (front, body) = rest
        .split_once("\n---")
        .ok_or("frontmatter is not closed")?;
    let meta: Value = serde_norway::from_str(front).map_err(|e| e.to_string())?;
    let Value::Object(meta) = meta else {
        return Err("frontmatter is not a map".into());
    };
    let mut fields = Fields::new();
    let mut id = None;
    for (key, value) in meta {
        let key = camel(&key);
        if key == "id" {
            id = value.as_str().map(str::to_owned);
            continue;
        }
        // YAML reads an unquoted timestamp as text already; keep it so.
        fields.insert(key, value);
    }
    let body = body
        .strip_prefix('\n')
        .unwrap_or(body)
        .trim_start_matches('\n');
    fields.insert("body".into(), Value::from(body.to_owned()));
    normalize(&mut fields);
    Ok((id.ok_or("no `id` in frontmatter")?, fields))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_file_becomes_fields_in_todays_names() {
        let text = "---\nid: t-0022cd\ntitle: Call Johnny\nstatus: todo\nkind: epic\nblocked-by: [t-1]\nself-review: false\ncreated: 2026-09-13T05:49:34.003Z\n---\n\n## Description\n\nHi.\n";
        let (id, f) = parse_task_file(text).unwrap();
        assert_eq!(id, "t-0022cd");
        assert_eq!(f["status"], "ready");
        assert_eq!(f["kind"], "milestone");
        assert_eq!(f["blockedBy"], json!(["t-1"]));
        assert_eq!(f["selfReview"], false);
        assert_eq!(f["created"], "2026-09-13T05:49:34.003Z");
        assert_eq!(f["body"], "## Description\n\nHi.\n");
    }

    #[test]
    fn names_become_camel_case() {
        assert_eq!(camel("blocked-by"), "blockedBy");
        assert_eq!(camel("source_task_id"), "sourceTaskId");
    }
}
