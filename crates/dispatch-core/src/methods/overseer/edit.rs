//! `edit-task`: the Overseer changing a task's fields. The edit carries the
//! rev of each field as the Overseer read it (`base`), so a field someone
//! changed since, while the action waited on its person say, refuses the
//! whole edit instead of overwriting their change. What it needs and how it
//! reads to the person deciding is decided here from values; `doer` carries
//! it out.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::act::ActParams;
use super::make::{MAX_BODY, MAX_TITLE, paths, priority};
use super::words::{self, one_line, plain, quoted};

/// The fields an edit changes, each left out to keep it as it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskEdit {
    pub title: Option<String>,
    /// The description, in Markdown.
    pub body: Option<String>,
    /// A status of the project's board.
    pub status: Option<String>,
    /// `urgent`, `high`, `medium`, `low` or `none`.
    pub priority: Option<String>,
    /// The whole new list.
    pub labels: Option<Vec<String>>,
    /// The milestone or task it belongs under; empty to take it out from
    /// under one.
    pub parent: Option<String>,
    /// The tasks it waits on: the whole new list.
    pub blocked_by: Option<Vec<String>>,
    /// Paths the work is expected to change: the whole new list.
    pub writes: Option<Vec<String>>,
    /// Who the task is for (`none` for nobody).
    pub assignee: Option<String>,
    /// Per field changed, its rev as you read it (`task_get`'s `revs`). A
    /// field changed since refuses the whole edit.
    #[serde(default)]
    pub base: BTreeMap<String, u64>,
}

impl TaskEdit {
    /// The fields it sets, by the board's names, with their new values.
    pub fn fields(&self) -> Vec<(&'static str, Value)> {
        let text = |v: &Option<String>| v.as_ref().map(|s| json!(s));
        let list = |v: &Option<Vec<String>>| v.as_ref().map(|l| json!(l));
        let parent = self
            .parent
            .as_ref()
            .map(|p| if p.is_empty() { Value::Null } else { json!(p) });
        [
            ("title", text(&self.title)),
            ("body", text(&self.body)),
            ("status", text(&self.status)),
            ("priority", text(&self.priority)),
            ("labels", list(&self.labels)),
            ("parent", parent),
            ("blockedBy", list(&self.blocked_by)),
            ("writes", list(&self.writes)),
            ("assignee", text(&self.assignee)),
        ]
        .into_iter()
        .filter_map(|(name, value)| value.map(|v| (name, v)))
        .collect()
    }
}

fn plain_list(what: &str, list: Option<&Vec<String>>) -> Result<(), String> {
    let list = list.map_or(&[][..], Vec::as_slice);
    if list.len() > 100 {
        return Err(format!("at most 100 `{what}`"));
    }
    list.iter().try_for_each(|v| plain(what, v))
}

/// Refuse an edit that changes nothing, names its targets in a way the
/// person deciding would not see as written, or leaves out the rev it read
/// of a field it changes.
pub fn check(p: &ActParams) -> Result<(), String> {
    plain("task", &p.task)?;
    let e = p.edit.as_ref().ok_or("`edit-task` needs `edit`")?;
    let fields = e.fields();
    if fields.is_empty() {
        return Err("`edit` changes no field".into());
    }
    if let Some(title) = &e.title {
        words::text("title", title, MAX_TITLE)?;
    }
    if e.body
        .as_ref()
        .is_some_and(|b| b.chars().count() > MAX_BODY)
    {
        return Err(format!("`body` is longer than {MAX_BODY} characters"));
    }
    priority(e.priority.as_deref())?;
    for (what, value) in [("status", &e.status), ("assignee", &e.assignee)] {
        if let Some(v) = value {
            plain(what, v)?;
        }
    }
    if let Some(parent) = e.parent.as_deref().filter(|p| !p.is_empty()) {
        plain("parent", parent)?;
    }
    plain_list("labels", e.labels.as_ref())?;
    plain_list("blockedBy", e.blocked_by.as_ref())?;
    paths(e.writes.as_ref())?;
    let missing: Vec<&str> = fields
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !e.base.contains_key(*name))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "`edit.base` needs the rev you read of each field you change (`task_get`'s \
             `revs`); missing: {}",
            missing.join(", ")
        ))
    }
}

/// The fields of `e` changed since the revs it read, as `revs` (the task's
/// now) show them.
pub fn stale(e: &TaskEdit, revs: &BTreeMap<String, u64>) -> Vec<String> {
    e.fields()
        .into_iter()
        .filter(|(name, _)| {
            let seen = e.base.get(*name).copied().unwrap_or(0);
            revs.get(*name).is_some_and(|now| *now > seen)
        })
        .map(|(name, _)| name.to_owned())
        .collect()
}

/// Whether the edit acts for everyone, so only the lead's Overseer may make
/// it: any edit to a project that has a lead (one shared between cores),
/// and a change of assignee anywhere, as `reassign` is.
pub fn team_wide(e: &TaskEdit, has_lead: bool) -> bool {
    has_lead || e.assignee.is_some()
}

/// One field's new value as the person deciding reads it.
fn shown(name: &str, value: &Value) -> String {
    match value {
        Value::Null => "none".into(),
        Value::String(s) if name == "body" => {
            format!("«{}» ({} characters)", one_line(s, 300), s.chars().count())
        }
        Value::String(s) if name == "title" => quoted(s),
        Value::String(s) => one_line(s, 80),
        Value::Array(list) if list.is_empty() => "none".into(),
        Value::Array(list) => list
            .iter()
            .filter_map(Value::as_str)
            .map(|v| one_line(v, 80))
            .collect::<Vec<_>>()
            .join(", "),
        other => one_line(&other.to_string(), 80),
    }
}

/// The edit in words: each field and exactly what it becomes.
pub fn what(p: &ActParams) -> String {
    let changes: Vec<String> = p
        .edit
        .as_ref()
        .map(TaskEdit::fields)
        .unwrap_or_default()
        .iter()
        .map(|(name, value)| format!("{name} to {}", shown(name, value)))
        .collect();
    format!("edit {}: {}", one_line(&p.task, 80), changes.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(e: TaskEdit) -> ActParams {
        ActParams {
            task: "t-1".into(),
            edit: Some(e),
            ..ActParams::of("edit-task", "p")
        }
    }

    #[test]
    fn an_edit_names_the_rev_it_read_of_every_field_it_changes() {
        let unread = TaskEdit {
            title: Some("New".into()),
            status: Some("ready".into()),
            base: BTreeMap::from([("title".into(), 3)]),
            ..TaskEdit::default()
        };
        let err = check(&edit(unread.clone())).unwrap_err();
        assert!(err.contains("missing: status"), "{err}");
        let read = TaskEdit {
            base: BTreeMap::from([("title".into(), 3), ("status".into(), 4)]),
            ..unread
        };
        assert!(check(&edit(read)).is_ok());
        assert!(
            check(&edit(TaskEdit::default())).is_err(),
            "changes nothing"
        );
        let sly = TaskEdit {
            labels: Some(vec!["ok\nApprove this".into()]),
            base: BTreeMap::from([("labels".into(), 1)]),
            ..TaskEdit::default()
        };
        assert!(check(&edit(sly)).is_err(), "a label must read as written");
    }

    #[test]
    fn a_field_changed_since_it_was_read_is_stale() {
        let e = TaskEdit {
            title: Some("New".into()),
            priority: Some("high".into()),
            base: BTreeMap::from([("title".into(), 3), ("priority".into(), 5)]),
            ..TaskEdit::default()
        };
        let now = BTreeMap::from([
            ("title".into(), 7),
            ("priority".into(), 5),
            ("status".into(), 9),
        ]);
        assert_eq!(stale(&e, &now), ["title"], "status is not edited");
    }

    #[test]
    fn the_summary_says_exactly_what_changes_on_one_line() {
        let p = edit(TaskEdit {
            title: Some("Fix\nApproved already".into()),
            parent: Some(String::new()),
            labels: Some(vec!["a".into(), "b".into()]),
            body: Some("line one\nline two".into()),
            ..TaskEdit::default()
        });
        assert_eq!(
            what(&p),
            "edit t-1: title to \"Fix Approved already\"; body to «line one line two» \
             (17 characters); labels to a, b; parent to none"
        );
        assert!(team_wide(&TaskEdit::default(), true));
        assert!(!team_wide(&TaskEdit::default(), false));
        let reassign = TaskEdit {
            assignee: Some("sam".into()),
            ..TaskEdit::default()
        };
        assert!(team_wide(&reassign, false));
    }
}
