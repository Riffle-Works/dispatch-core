//! A query's answer as CSV, for a spreadsheet.

use super::subject::{Hit, value};

/// The columns when none are named.
pub const COLUMNS: &[&str] = &[
    "id", "title", "status", "priority", "assignee", "labels", "dueDate", "estimate",
];

/// `hits` as CSV: a header row, then one row each. A list is joined by `; `.
pub fn write(hits: &[Hit], columns: &[String]) -> String {
    let mut out = line(columns.iter().map(String::as_str));
    for hit in hits {
        let cells: Vec<String> = columns.iter().map(|c| value(hit, c).display()).collect();
        out.push_str(&line(cells.iter().map(String::as_str)));
    }
    out
}

fn line<'a>(cells: impl Iterator<Item = &'a str>) -> String {
    let mut row = cells.map(cell).collect::<Vec<_>>().join(",");
    row.push_str("\r\n");
    row
}

/// One cell, quoted when it holds a comma, a quote or a line break. Text a
/// spreadsheet would run as a formula (`=`, `+`, `-`, `@`, a tab) gets a
/// leading `'`; a plain number such as `-3` is left alone.
fn cell(text: &str) -> String {
    let formula =
        text.starts_with(['=', '+', '-', '@', '\t', '\r']) && text.parse::<f64>().is_err();
    let text = if formula {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}
