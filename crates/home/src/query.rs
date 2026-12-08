//! `task.query`: Linear's filter language, sort and grouping, as values in
//! and values out.
//!
//! A [`Query`] holds a filter tree (`filter`), the same filter as words
//! (`q`), sort keys, a group and a sub-group. [`matching`] runs the filter
//! over one project's board; [`arrange`] sorts what matched across projects,
//! groups it and counts each group. Agents, the CLI, the app and saved
//! views (lane B3) all use this one language.
//!
//! Owned by lane B (B1) of `docs/plans/2026-12-06-linear-parity.md`.

mod arrange;
pub mod csv;
mod filter;
mod subject;
mod words;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use arrange::{Dir, Group, Sort};
pub use filter::{All, Any, Cond, Filter, Not, Op};
pub use subject::{
    Facts, Hit, Live, Scope, Subject, VIRTUAL, Val, day_of, relative_day, text_of, value,
};
pub use words::parse as parse_words;

/// What to find and how to lay it out. Saved views store this.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Query {
    /// The filter tree: `{"field", "op", "value"}`, or `{"and": [...]}`,
    /// `{"or": [...]}`, `{"not": ...}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<Filter>,
    /// The filter as words, joined to `filter` by AND:
    /// `status:working assignee:me -label:bug due<+7d is:blocked login`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    /// Sort keys, first first. Ties fall to manual order, then age.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort: Vec<Sort>,
    /// Group on this field (`status`, `assignee`, `labels`, `priority`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Split each group on this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_group: Option<String>,
    /// List groups no task falls in (each status, each priority, ...).
    #[serde(default, skip_serializing_if = "is_false")]
    pub empty_groups: bool,
    /// Include archived tasks (left out by default).
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(b: &bool) -> bool {
    !*b
}

impl Query {
    /// The one filter this query runs, checked: `filter` and `q` together,
    /// archived tasks left out unless asked for.
    pub fn compile(&self) -> Result<Filter, String> {
        let mut parts = Vec::new();
        if let Some(f) = &self.filter {
            parts.push(f.clone());
        }
        if let Some(q) = self.q.as_deref().filter(|q| !q.trim().is_empty()) {
            parts.push(parse_words(q)?);
        }
        if !self.archived {
            parts.push(Filter::cond("archivedAt", Op::Empty, Value::Null));
        }
        let filter = Filter::all(parts);
        filter.check()?;
        for field in self
            .sort
            .iter()
            .map(|s| s.field.as_str())
            .chain(self.group.as_deref())
            .chain(self.sub_group.as_deref())
        {
            if !subject::known_field(field) || field == "content" {
                return Err(format!("cannot sort or group on `{field}`"));
            }
        }
        Ok(filter)
    }
}

/// Every live task of `scope`'s board that `filter` matches, unordered.
pub fn matching(filter: &Filter, scope: &Scope<'_>) -> Vec<Hit> {
    scope
        .board
        .tasks
        .iter()
        .filter(|(_, t)| !t.removed)
        .filter_map(|(id, task)| {
            let live = Live {
                project: scope.project,
                id,
                task,
                facts: scope.facts(id, task),
            };
            filter.test(&live, scope).then(|| Hit {
                project: scope.project.to_owned(),
                id: id.clone(),
                task: crate::Task {
                    fields: task.fields.clone(),
                    records: Vec::new(),
                    removed: false,
                },
                facts: live.facts,
            })
        })
        .collect()
}

/// The answer: matching tasks in order (at most `limit`), how many matched,
/// and the groups.
#[derive(Debug, Clone, PartialEq)]
pub struct Arranged {
    pub hits: Vec<Hit>,
    pub total: usize,
    pub groups: Vec<Group>,
}

/// Sort `hits` (from one or more projects), group them, then keep the first
/// `limit`. `statuses` orders status groups: every project's, in order.
pub fn arrange(
    query: &Query,
    mut hits: Vec<Hit>,
    statuses: &[String],
    limit: Option<usize>,
) -> Arranged {
    arrange::sort(&mut hits, &query.sort);
    let total = hits.len();
    let shown = limit.unwrap_or(total).min(total);
    let groups = match query.group.as_deref() {
        Some(field) => arrange::group(
            &hits,
            field,
            query.sub_group.as_deref(),
            statuses,
            query.empty_groups,
            shown,
        ),
        None => Vec::new(),
    };
    hits.truncate(shown);
    Arranged {
        hits,
        total,
        groups,
    }
}
