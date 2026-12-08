//! A filter written as words, for the CLI, the command menu and agents:
//!
//! ```text
//! status:working assignee:me -label:bug priority:urgent,high
//! due<+7d estimate>=3 has:dueDate no:assignee is:blocked "login page"
//! ```
//!
//! `field:value` is `is` (`anyOf` with commas); a leading `-` negates;
//! `<`, `<=`, `>`, `>=` compare; `has:` and `no:` test for a value; `is:`
//! names a state (`open`, `done`, `blocked`, `blocking`, `parent`,
//! `archived`); any other word must appear in the content. Every term
//! must hold.

use serde_json::Value;

use super::filter::{Filter, Op};

/// The filter `text` writes, or what is wrong with it.
pub fn parse(text: &str) -> Result<Filter, String> {
    let terms = tokens(text)?
        .iter()
        .map(|t| term(t))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Filter::all(terms))
}

fn term(token: &str) -> Result<Filter, String> {
    let (negated, token) = match token.strip_prefix('-') {
        Some(rest) if !rest.is_empty() => (true, rest),
        _ => (false, token),
    };
    let filter = positive(token)?;
    Ok(if negated { filter.negate() } else { filter })
}

fn positive(token: &str) -> Result<Filter, String> {
    for (sign, op) in [
        ("<=", Op::Lte),
        (">=", Op::Gte),
        ("<", Op::Lt),
        (">", Op::Gt),
    ] {
        if let Some((field, value)) = token.split_once(sign)
            && !field.is_empty()
            && !field.contains(':')
        {
            return Ok(Filter::cond(&alias(field), op, Value::from(value)));
        }
    }
    let Some((field, value)) = token.split_once(':') else {
        return Ok(Filter::cond("content", Op::Contains, Value::from(token)));
    };
    if value.is_empty() {
        return Err(format!("`{token}` names no value"));
    }
    match field {
        "has" => Ok(Filter::cond(&alias(value), Op::NotEmpty, Value::Null)),
        "no" => Ok(Filter::cond(&alias(value), Op::Empty, Value::Null)),
        "is" => state(value),
        _ if value.contains(',') => Ok(Filter::cond(
            &alias(field),
            Op::AnyOf,
            value
                .split(',')
                .filter(|v| !v.is_empty())
                .map(Value::from)
                .collect(),
        )),
        _ => Ok(Filter::cond(&alias(field), Op::Is, Value::from(value))),
    }
}

/// `is:open` and the like.
fn state(word: &str) -> Result<Filter, String> {
    let done = || Value::from(vec!["completed", "canceled"]);
    Ok(match word {
        "open" => Filter::cond("statusType", Op::NoneOf, done()),
        "done" | "closed" => Filter::cond("statusType", Op::AnyOf, done()),
        "blocked" => Filter::cond("blocked", Op::Is, Value::Bool(true)),
        "blocking" => Filter::cond("blocking", Op::Is, Value::Bool(true)),
        "parent" => Filter::cond("hasSubIssues", Op::Is, Value::Bool(true)),
        "archived" => Filter::cond("archivedAt", Op::NotEmpty, Value::Null),
        other => {
            return Err(format!(
                "`is:{other}` is not a state; try open, done, blocked, blocking, parent or archived"
            ));
        }
    })
}

/// Short names people type for fields.
fn alias(field: &str) -> String {
    match field {
        "label" => "labels",
        "due" => "dueDate",
        "start" => "startDate",
        "type" => "statusType",
        "blocker" | "blockedby" => "blockedBy",
        "under" => "ancestors",
        "estimate" | "points" => "estimate",
        other => other,
    }
    .to_owned()
}

/// Words split on spaces, `"quoted words"` kept whole.
fn tokens(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if quoted {
        return Err("a quote is not closed".into());
    }
    if !word.is_empty() {
        out.push(word);
    }
    Ok(out)
}
