//! What a filter, a sort or a group reads from a task: its fields, and the
//! facts that need the whole board (blocked, blocking, sub-issues, the
//! chain of parents) or the project's statuses.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::Task;
use crate::model::StatusModel;
use crate::rules::Board;

/// Fields a query may name that are not stored on the task.
pub const VIRTUAL: &[&str] = &[
    "id",
    "project",
    "statusType",
    "blocked",
    "blocking",
    "hasSubIssues",
    "ancestors",
    "content",
    "manual",
];

/// One project's board, as a query reads it.
#[derive(Debug)]
pub struct Scope<'a> {
    pub project: &'a str,
    pub board: &'a Board,
    pub model: &'a StatusModel,
    /// Who `me` names: the caller.
    pub me: &'a str,
    /// Today, as a Julian day (UTC), for relative dates.
    pub today: i64,
    /// Ids some live task names as its parent.
    parents: BTreeSet<&'a str>,
    /// Ids some live, open task is blocked by.
    blocking: BTreeSet<&'a str>,
}

impl<'a> Scope<'a> {
    pub fn new(
        project: &'a str,
        board: &'a Board,
        model: &'a StatusModel,
        me: &'a str,
        now_ms: i64,
    ) -> Scope<'a> {
        let mut parents = BTreeSet::new();
        let mut blocking = BTreeSet::new();
        for task in board.tasks.values().filter(|t| !t.removed) {
            if let Some(parent) = task.value("parent").and_then(Value::as_str) {
                parents.insert(parent);
            }
            let status = task.value("status").and_then(Value::as_str).unwrap_or("");
            if model.is_done(status) {
                continue;
            }
            for blocker in texts(task.value("blockedBy")) {
                blocking.insert(blocker);
            }
        }
        Scope {
            project,
            board,
            model,
            me,
            today: day_of_ms(now_ms),
            parents,
            blocking,
        }
    }

    /// The facts about one of this board's tasks.
    pub fn facts(&self, id: &str, task: &Task) -> Facts {
        let status = task.value("status").and_then(Value::as_str).unwrap_or("");
        let open = |other: &str| {
            self.board.live(other).is_some_and(|t| {
                !self
                    .model
                    .is_done(t.value("status").and_then(Value::as_str).unwrap_or(""))
            })
        };
        Facts {
            status_type: self.model.kind_of(status).to_owned(),
            status_rank: self
                .model
                .statuses
                .iter()
                .position(|s| s.name == status)
                .unwrap_or(self.model.statuses.len()),
            blocked: texts(task.value("blockedBy")).any(open),
            blocking: self.blocking.contains(id),
            has_sub_issues: self.parents.contains(id),
            ancestors: self.ancestors(task),
        }
    }

    /// Every task above this one through `parent` and `milestone`, nearest
    /// first, each once.
    fn ancestors(&self, task: &Task) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut next: Vec<&str> = ups(task).collect();
        while let Some(id) = next.pop() {
            if out.iter().any(|seen| seen == id) {
                continue;
            }
            out.push(id.to_owned());
            if let Some(up) = self.board.tasks.get(id) {
                next.extend(ups(up));
            }
        }
        out
    }
}

fn ups(task: &Task) -> impl Iterator<Item = &str> {
    ["parent", "milestone"]
        .into_iter()
        .filter_map(|f| task.value(f).and_then(Value::as_str))
}

fn texts(v: Option<&Value>) -> impl Iterator<Item = &str> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// What a task is, beyond its fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    /// The status's workflow type: `backlog`, `started`, `completed`, ...
    pub status_type: String,
    /// The status's place in the project's list; unknown ones sort last.
    pub status_rank: usize,
    /// Some open task it is blocked by is still open.
    pub blocked: bool,
    /// Some open task is blocked by it.
    pub blocking: bool,
    pub has_sub_issues: bool,
    pub ancestors: Vec<String>,
}

/// A task a query can read.
pub trait Subject {
    fn project(&self) -> &str;
    fn id(&self) -> &str;
    fn raw(&self, field: &str) -> Option<&Value>;
    fn facts(&self) -> &Facts;
    /// Its words: title, body and, where the subject has them, comments.
    fn content(&self) -> String;
}

/// A task as one board holds it, records and all.
#[derive(Debug)]
pub struct Live<'a> {
    pub project: &'a str,
    pub id: &'a str,
    pub task: &'a Task,
    pub facts: Facts,
}

impl Subject for Live<'_> {
    fn project(&self) -> &str {
        self.project
    }
    fn id(&self) -> &str {
        self.id
    }
    fn raw(&self, field: &str) -> Option<&Value> {
        self.task.value(field)
    }
    fn facts(&self) -> &Facts {
        &self.facts
    }
    fn content(&self) -> String {
        let mut words = words_of(|f| self.task.value(f));
        for record in &self.task.records {
            if record.kind == "comment" {
                words.push('\n');
                words.push_str(&text_of(&record.entry));
            }
        }
        words
    }
}

/// A task that matched: its fields (with their revs), and its facts.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub project: String,
    pub id: String,
    pub task: Task,
    pub facts: Facts,
}

impl Subject for Hit {
    fn project(&self) -> &str {
        &self.project
    }
    fn id(&self) -> &str {
        &self.id
    }
    fn raw(&self, field: &str) -> Option<&Value> {
        self.task.value(field)
    }
    fn facts(&self) -> &Facts {
        &self.facts
    }
    fn content(&self) -> String {
        words_of(|f| self.task.value(f))
    }
}

fn words_of<'v>(get: impl Fn(&str) -> Option<&'v Value>) -> String {
    let title = get("title").and_then(Value::as_str).unwrap_or("");
    let body = get("body").and_then(Value::as_str).unwrap_or("");
    format!("{title}\n{body}")
}

/// A comment's words: the text itself, or its `text` or `body`.
pub fn text_of(entry: &Value) -> String {
    match entry {
        Value::String(s) => s.clone(),
        Value::Object(o) => ["text", "body"]
            .iter()
            .find_map(|k| o.get(*k).and_then(Value::as_str))
            .map_or_else(|| entry.to_string(), str::to_owned),
        other => other.to_string(),
    }
}

/// A field's value, as a query compares it.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Text(String),
    Texts(Vec<String>),
    Num(f64),
    Bool(bool),
}

impl Val {
    /// Nothing there: null, blank, `none`, or an empty list.
    pub fn is_empty(&self) -> bool {
        match self {
            Val::Null => true,
            Val::Text(t) => t.is_empty() || t == "none",
            Val::Texts(ts) => ts.is_empty(),
            Val::Num(_) | Val::Bool(_) => false,
        }
    }

    /// The value as words, a list joined by `; `.
    pub fn display(&self) -> String {
        match self {
            Val::Null => String::new(),
            Val::Text(t) => t.clone(),
            Val::Texts(ts) => ts.join("; "),
            Val::Num(n) => Value::from(*n).to_string(),
            Val::Bool(b) => b.to_string(),
        }
    }
}

/// What `field` holds for `s`.
pub fn value(s: &impl Subject, field: &str) -> Val {
    let facts = s.facts();
    match field {
        "id" => Val::Text(s.id().to_owned()),
        "project" => Val::Text(s.project().to_owned()),
        "statusType" => Val::Text(facts.status_type.clone()),
        "blocked" => Val::Bool(facts.blocked),
        "blocking" => Val::Bool(facts.blocking),
        "hasSubIssues" => Val::Bool(facts.has_sub_issues),
        "ancestors" => Val::Texts(facts.ancestors.clone()),
        "content" => Val::Text(s.content()),
        "manual" => value(s, "sortOrder"),
        _ => from_json(s.raw(field)),
    }
}

fn from_json(v: Option<&Value>) -> Val {
    match v {
        None | Some(Value::Null) => Val::Null,
        Some(Value::String(s)) => Val::Text(s.clone()),
        Some(Value::Number(n)) => n.as_f64().map_or(Val::Null, Val::Num),
        Some(Value::Bool(b)) => Val::Bool(*b),
        Some(Value::Array(items)) => Val::Texts(
            items
                .iter()
                .map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_owned))
                .collect(),
        ),
        // `cycle` and the like: named by their id, else their name.
        Some(Value::Object(o)) => ["id", "name"]
            .iter()
            .find_map(|k| o.get(*k).and_then(Value::as_str))
            .map_or_else(
                || Val::Text(Value::Object(o.clone()).to_string()),
                |s| Val::Text(s.to_owned()),
            ),
    }
}

/// The Julian day (UTC) of a moment in ms.
pub fn day_of_ms(ms: i64) -> i64 {
    time::OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000))
        .map_or(0, |t| i64::from(t.date().to_julian_day()))
}

/// The Julian day of a stored date: `2026-12-08` or an RFC 3339 time.
pub fn day_of(text: &str) -> Option<i64> {
    use time::format_description::well_known::Rfc3339;
    if let Ok(t) = time::OffsetDateTime::parse(text, &Rfc3339) {
        return Some(i64::from(
            t.to_offset(time::UtcOffset::UTC).date().to_julian_day(),
        ));
    }
    let mut parts = text.get(..10)?.split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u8 = parts.next()?.parse().ok()?;
    let day: u8 = parts.next()?.parse().ok()?;
    let month = time::Month::try_from(month).ok()?;
    time::Date::from_calendar_date(year, month, day)
        .ok()
        .map(|d| i64::from(d.to_julian_day()))
}

/// The day a filter's date names, as a Julian day: `today`, `yesterday`,
/// `tomorrow`, an offset from today (`-7d`, `+2w`, `3m`, `-1y`; no sign is
/// ahead), or a date.
pub fn relative_day(text: &str, today: i64) -> Option<i64> {
    let text = text.trim();
    match text {
        "today" | "now" => return Some(today),
        "yesterday" => return Some(today - 1),
        "tomorrow" => return Some(today + 1),
        _ => {}
    }
    if let Some(day) = day_of(text) {
        return Some(day);
    }
    let (sign, rest) = match text.as_bytes().first()? {
        b'-' => (-1, &text[1..]),
        b'+' => (1, &text[1..]),
        _ => (1, text),
    };
    let unit = rest.chars().last()?;
    let n: i64 = rest[..rest.len() - unit.len_utf8()].parse().ok()?;
    let n = n * sign;
    match unit {
        'd' => Some(today + n),
        'w' => Some(today + 7 * n),
        'm' => add_months(today, n),
        'y' => add_months(today, 12 * n),
        _ => None,
    }
}

/// `day` moved by whole months, kept to the month's last day.
fn add_months(day: i64, months: i64) -> Option<i64> {
    let date = time::Date::from_julian_day(i32::try_from(day).ok()?).ok()?;
    let index = i64::from(date.year()) * 12 + i64::from(u8::from(date.month())) - 1 + months;
    let year = i32::try_from(index.div_euclid(12)).ok()?;
    let month = time::Month::try_from(u8::try_from(index.rem_euclid(12) + 1).ok()?).ok()?;
    (1..=date.day())
        .rev()
        .find_map(|d| time::Date::from_calendar_date(year, month, d).ok())
        .map(|d| i64::from(d.to_julian_day()))
}

/// Keys a query knows: every task field, the stamped ones, and `VIRTUAL`.
pub fn known_field(name: &str) -> bool {
    crate::model::field_names().any(|f| f == name)
        || crate::model::STAMPED.contains(&name)
        || VIRTUAL.contains(&name)
}
