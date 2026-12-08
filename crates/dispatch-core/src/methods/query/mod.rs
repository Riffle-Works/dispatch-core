//! `task.query`: filter, group and order tasks, in one project or all;
//! `task.search` and `search`: find them, and docs, projects and people, by
//! words.
//!
//! The language is `home::query`'s; this module reads the boards, resolves
//! `me` and renders the answer. Saved views run through `run`.
//!
//! Owned by lane B (B1) of `docs/plans/2026-12-06-linear-parity.md`.

mod render;
pub(crate) mod run;
mod search;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
pub(crate) mod tests;

use home::query::{Filter, Query, Sort};
use kernel::methods::{Access, MethodTable, method};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::methods::task::board::Board;
pub(crate) use render::answer as render_answer;
use run::Over;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct QueryParams {
    /// The project: its id, name or folder. The CLI fills in the working
    /// directory; left out, or with `everywhere`, every project you can read.
    pub project: Option<String>,
    /// Query every project you can read, whatever `project` says.
    #[serde(default)]
    pub everywhere: bool,
    /// The filter as words: `status:working assignee:me -label:bug
    /// priority:urgent,high due<+7d has:estimate is:blocked "login page"`.
    pub q: Option<String>,
    /// The filter as a tree: `{"field","op","value"}` conditions under
    /// `{"and": [...]}`, `{"or": [...]}` and `{"not": ...}`. Ops: is, isNot,
    /// anyOf, noneOf, allOf, empty, notEmpty, contains, notContains, lt,
    /// lte, gt, gte, between.
    pub filter: Option<Filter>,
    /// Sort keys, first first: `[{"field": "priority"}, {"field":
    /// "dueDate", "dir": "desc"}]`.
    pub sort: Option<Vec<Sort>>,
    /// Group on a field: `status`, `priority`, `assignee`, `labels`, ...
    pub group: Option<String>,
    /// Split each group on another field.
    pub sub_group: Option<String>,
    /// List groups no task falls in (each status, each priority).
    #[serde(default)]
    pub empty_groups: bool,
    /// Include archived tasks.
    #[serde(default)]
    pub archived: bool,
    /// At most this many tasks; counts still take every match.
    pub limit: Option<u32>,
    /// `csv` adds the tasks as CSV (and prints only that).
    pub format: Option<Format>,
    /// The CSV's columns: any field a filter may name. Default: id, title,
    /// status, priority, assignee, labels, dueDate, estimate.
    pub columns: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Format {
    Json,
    Csv,
}

impl QueryParams {
    fn query(&self) -> Query {
        Query {
            filter: self.filter.clone(),
            q: self.q.clone(),
            sort: self.sort.clone().unwrap_or_default(),
            group: self.group.clone(),
            sub_group: self.sub_group.clone(),
            empty_groups: self.empty_groups,
            archived: self.archived,
        }
    }

    fn over(&self) -> Over<'_> {
        match self.project.as_deref() {
            Some(p) if !self.everywhere => Over::One(p),
            _ => Over::Every,
        }
    }
}

/// Add `task.query`.
pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "task.query",
            "Find tasks with Linear's filters, sorted and grouped, with counts.\n\nWrite the \
             filter as words (`q`) or as a tree (`filter`); both together must hold. `me` is \
             you. Archived tasks are left out unless `archived`.",
            move |ctx, p: QueryParams| {
                let limit = p.limit.map(|n| n as usize);
                let (mut answer, hits) = run::run(&b, ctx, &p.over(), &p.query(), limit)?;
                if p.format == Some(Format::Csv) {
                    let columns = p.columns.clone().unwrap_or_else(|| {
                        home::query::csv::COLUMNS
                            .iter()
                            .map(|c| (*c).to_owned())
                            .collect()
                    });
                    answer.csv = Some(home::query::csv::write(&hits, &columns));
                }
                Ok(answer)
            },
        )
        .positional(&["q"])
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(render::answer),
    );
    table.open_to_phone("task.query");
    search::register(table, board);
}
