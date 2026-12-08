//! Saved views: the `view` collection. A view is a name, a `task.query`
//! query, how to show it (`display`: list or board, grouping, properties
//! shown; the app's own JSON), an icon and colour, and who made it (`owner`).
//!
//! Team views are this collection, in the project's line, so every teammate
//! sees them. Personal views have the same shape but live in the machine
//! database (decision 3 of the plan); `check` is the rule for both.
//!
//! Owned by lane B (B3) of `docs/plans/2026-12-06-linear-parity.md`.

use serde_json::{Map, Value};

use crate::collection::{At, Change, Item, Kind, Refuse, basic};
use crate::query::Query;

pub const KINDS: &[Kind] = &[Kind {
    name: "view",
    lane: "B",
    decide,
}];

fn decide(_at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    basic(current, op, check)
}

/// A view's value: a non-blank `name`, a `query` that compiles, and, when
/// given, `display` an object and `owner`, `icon` and `color` text.
pub fn check(value: &Map<String, Value>) -> Result<(), Refuse> {
    let name = value.get("name").and_then(Value::as_str).unwrap_or("");
    if name.trim().is_empty() {
        return Err(Refuse::invalid("a view needs a name"));
    }
    let query = value
        .get("query")
        .ok_or_else(|| Refuse::invalid("a view needs a query"))?;
    let query: Query = serde_json::from_value(query.clone())
        .map_err(|e| Refuse::invalid(format!("the view's query: {e}")))?;
    query
        .compile()
        .map_err(|e| Refuse::invalid(format!("the view's query: {e}")))?;
    if value.get("display").is_some_and(|d| !d.is_object()) {
        return Err(Refuse::invalid("a view's display is an object"));
    }
    for key in ["owner", "icon", "color", "description"] {
        if value
            .get(key)
            .is_some_and(|v| !v.is_string() && !v.is_null())
        {
            return Err(Refuse::invalid(format!("a view's {key} is text")));
        }
    }
    Ok(())
}
