//! A tracker's CSV export as an [`Export`] (N3), so the cutover plan
//! imports it as it imports Linear: Linear's own CSV, Jira's, or any file
//! with a title column. Columns are found by their header, in any order
//! and any case; a header Jira repeats (`Labels`) is read every time.
//!
//! Each row's id is its key column (`ID`, `Issue key`, `Key`); a file
//! without one ids each row by a hash of its cells, so an unchanged row
//! is still found again. A key such as `ENG-12` also keeps its number
//! (decision 5). Issues are linked as `csv:<id>`, never as Linear's, and
//! their people (by email when the cell holds one, else by name) carry no
//! Linear id. Jira names a parent by its `Issue id`, a number of its own,
//! so a parent is looked up by that column as well as by the key.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use sha2::{Digest, Sha256};

use dates::day;

use super::export::{Export, Issue, Label, Person, State};

mod dates;
#[cfg(test)]
mod tests;

/// The rows a file may hold.
pub const MAX_ROWS: usize = 50_000;

/// What a column holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Col {
    Id,
    /// Jira's own number for the issue, which its `Parent` column names.
    JiraId,
    Title,
    Description,
    Status,
    Priority,
    Estimate,
    Assignee,
    Creator,
    Labels,
    Due,
    Created,
    Archived,
    Parent,
    Url,
}

fn column(header: &str) -> Option<Col> {
    let h = header.trim().trim_start_matches('\u{feff}').to_lowercase();
    Some(match h.as_str() {
        "id" | "issue key" | "key" | "identifier" => Col::Id,
        "issue id" => Col::JiraId,
        "title" | "summary" | "name" => Col::Title,
        "description" | "body" => Col::Description,
        "status" | "state" => Col::Status,
        "priority" => Col::Priority,
        "estimate" | "story points" | "custom field (story points)" | "points" => Col::Estimate,
        "assignee" | "assignee email" | "owner" => Col::Assignee,
        "creator" | "reporter" | "author" => Col::Creator,
        "labels" | "label" | "tags" => Col::Labels,
        "due date" | "due" | "duedate" => Col::Due,
        "created" | "created at" | "created date" => Col::Created,
        "archived" | "archived at" => Col::Archived,
        "parent issue" | "parent" | "parent key" | "parent id" => Col::Parent,
        "url" | "link" => Col::Url,
        _ => return None,
    })
}

/// The rows of a CSV text (RFC 4180: quoted cells hold commas, quotes
/// doubled, and line breaks), without empty lines.
pub fn rows(text: &str) -> Result<Vec<Vec<String>>, String> {
    let (mut out, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut chars) = (false, text.chars().peekable());
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            (true, '"') => quoted = false,
            (false, '"') if cell.is_empty() => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut cell)),
            (false, '\r') => {}
            (false, '\n') => {
                row.push(std::mem::take(&mut cell));
                if row.iter().any(|c| !c.is_empty()) {
                    out.push(std::mem::take(&mut row));
                } else {
                    row.clear();
                }
                if out.len() > MAX_ROWS {
                    return Err(format!("more than {MAX_ROWS} rows"));
                }
            }
            (_, c) => cell.push(c),
        }
    }
    if quoted {
        return Err("a quoted cell is not closed".into());
    }
    row.push(cell);
    if row.iter().any(|c| !c.is_empty()) {
        out.push(row);
    }
    Ok(out)
}

/// Linear's numbers for a priority word (0 none, 1 urgent … 4 low).
fn priority(word: &str) -> i64 {
    match word.trim().to_lowercase().as_str() {
        "urgent" | "highest" | "blocker" | "critical" | "p0" | "1" => 1,
        "high" | "major" | "p1" | "2" => 2,
        "medium" | "normal" | "p2" | "3" => 3,
        "low" | "lowest" | "minor" | "trivial" | "p3" | "p4" | "4" => 4,
        _ => 0,
    }
}

/// A workflow type for a status word, as Linear's types go.
fn kind(status: &str) -> &'static str {
    let s = status.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| s.contains(w));
    if has(&["cancel", "won't", "wont", "duplicate", "rejected"]) {
        "canceled"
    } else if has(&[
        "done", "complete", "closed", "resolved", "shipped", "released",
    ]) {
        "completed"
    } else if has(&["progress", "review", "started", "doing", "testing"]) {
        "started"
    } else if has(&["backlog", "icebox", "triage"]) {
        "backlog"
    } else {
        "unstarted"
    }
}

const KINDS: [&str; 5] = ["backlog", "unstarted", "started", "completed", "canceled"];

fn person(cell: &str) -> Option<Person> {
    let cell = cell.trim();
    if cell.is_empty() {
        return None;
    }
    Some(if cell.contains('@') {
        Person {
            id: cell.to_lowercase(),
            display_name: cell.split('@').next().unwrap_or("").to_owned(),
            email: cell.to_owned(),
            ..Person::default()
        }
    } else {
        Person {
            id: cell.to_owned(),
            name: cell.to_owned(),
            ..Person::default()
        }
    })
}

/// A file's rows as an export from `source` (`csv`).
pub fn read(text: &str) -> Result<Export, String> {
    let mut all = rows(text)?.into_iter();
    let header = all.next().ok_or("the file is empty")?;
    let cols: Vec<Option<Col>> = header.iter().map(|h| column(h)).collect();
    if !cols.contains(&Some(Col::Title)) {
        return Err("no title column (`Title`, `Summary` or `Name`)".into());
    }
    let mut out = Export {
        source: Some("csv".into()),
        ..Export::default()
    };
    let mut people: BTreeMap<String, Person> = BTreeMap::new();
    let mut labels: BTreeMap<String, String> = BTreeMap::new();
    let mut statuses: Vec<String> = Vec::new();
    // Each issue's row, and the issue each of Jira's own numbers is.
    let (mut lines, mut jira) = (Vec::new(), BTreeMap::new());
    for (n, row) in all.enumerate() {
        let mut issue = Issue::default();
        let mut jira_id = None;
        for (col, cell) in cols.iter().zip(&row) {
            let Some(col) = col else { continue };
            let text = cell.trim();
            if text.is_empty() {
                continue;
            }
            let mut someone = || {
                let p = person(text)?;
                let id = p.id.clone();
                people.entry(id.clone()).or_insert(p);
                Some(id)
            };
            match col {
                Col::Id => text.clone_into(&mut issue.id),
                Col::JiraId => jira_id = Some(text.to_owned()),
                Col::Title => text.clone_into(&mut issue.title),
                Col::Description => text.clone_into(&mut issue.description),
                Col::Status => text.clone_into(&mut issue.state),
                Col::Priority => issue.priority = priority(text),
                Col::Estimate => issue.estimate = text.parse().ok(),
                Col::Assignee => issue.assignee = someone(),
                Col::Creator => issue.creator = someone(),
                Col::Labels => {
                    for l in text.split(',').map(str::trim).filter(|l| !l.is_empty()) {
                        labels
                            .entry(l.to_lowercase())
                            .or_insert_with(|| l.to_owned());
                        issue.labels.push(l.to_owned());
                    }
                }
                Col::Due => {
                    issue.due_date = day(text);
                    if issue.due_date.is_none() {
                        out.truncated.push(format!(
                            "row {}: due date `{text}` left out: write it as 2026-12-30",
                            n + 2
                        ));
                    }
                }
                Col::Created => text.clone_into(&mut issue.created_at),
                Col::Archived => issue.archived_at = Some(text.to_owned()),
                Col::Parent => issue.parent = Some(text.to_owned()),
                Col::Url if text.starts_with("https://") || text.starts_with("http://") => {
                    text.clone_into(&mut issue.url);
                }
                Col::Url => {}
            }
        }
        if issue.title.is_empty() {
            out.truncated.push(format!("row {}: no title", n + 2));
            continue;
        }
        if issue.id.is_empty() {
            let hash = Sha256::digest(row.join("\u{1f}").as_bytes());
            issue.id = format!("row-{}", &hex(&hash)[..16]);
        } else if let Some((key, number)) = home::model::keys::parse_key(&issue.id) {
            issue.identifier = home::model::keys::format_key(&key, number);
            issue.number = number;
            if out.key.is_empty() {
                out.key = key;
            }
        }
        if !issue.state.is_empty() && !statuses.contains(&issue.state) {
            statuses.push(issue.state.clone());
        }
        if let Some(id) = jira_id {
            jira.insert(id, issue.id.clone());
        }
        lines.push(n + 2);
        out.issues.push(issue);
    }
    parents(&mut out, &jira, &lines);
    out.people = people.into_values().collect();
    out.labels = labels
        .into_iter()
        .map(|(id, name)| Label {
            id,
            name,
            ..Label::default()
        })
        .collect();
    out.states = states(statuses);
    Ok(out)
}

/// Point each parent at its row's id, by key or by Jira's own number, and
/// say which parents the file does not hold.
fn parents(out: &mut Export, jira: &BTreeMap<String, String>, lines: &[usize]) {
    let ids: BTreeSet<String> = out.issues.iter().map(|i| i.id.clone()).collect();
    for (issue, line) in out.issues.iter_mut().zip(lines) {
        let Some(parent) = issue.parent.take() else {
            continue;
        };
        issue.parent = match jira.get(&parent) {
            _ if ids.contains(&parent) => Some(parent),
            Some(id) => Some(id.clone()),
            None => {
                out.truncated.push(format!(
                    "row {line}: parent `{parent}` left out: it is not in the file"
                ));
                None
            }
        };
    }
}

/// The file's status words as workflow states, in the order work moves.
fn states(mut words: Vec<String>) -> Vec<State> {
    let rank = |s: &String| KINDS.iter().position(|k| *k == kind(s)).unwrap_or(0);
    words.sort_by_key(rank);
    words
        .into_iter()
        .enumerate()
        .map(|(i, name)| State {
            kind: kind(&name).into(),
            name,
            position: f64::from(u32::try_from(i).unwrap_or(u32::MAX)),
            ..State::default()
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}
