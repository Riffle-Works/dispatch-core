//! `task.search` (tasks by words, ranked) and `search` (tasks, docs,
//! projects and people in one ranked list, for the command menu). The
//! ranking is `home::search`'s.

use home::search::{Matched, Score, Terms, Text, score, tasks};
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::run::{Over, readable};
use crate::methods::project::Project;
use crate::methods::task::board::Board;
use crate::methods::task::types::{TaskView, view};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaskSearchParams {
    /// The project: its id, name or folder. The CLI fills in the working
    /// directory; left out, or with `everywhere`, every project you can read.
    pub project: Option<String>,
    /// Search every project you can read.
    #[serde(default)]
    pub everywhere: bool,
    /// Words, a key (`DIS-123`, `#123`) or an id.
    pub query: String,
    /// Include archived tasks.
    #[serde(default)]
    pub archived: bool,
    /// At most this many (default 20).
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskHit {
    pub task: TaskView,
    #[serde(flatten)]
    pub score: Score,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TaskHits {
    /// Best first.
    pub hits: Vec<TaskHit>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SearchParams {
    /// Words, a key (`DIS-123`) or an id.
    pub query: String,
    /// Only these kinds: `task`, `doc`, `project`, `person`. Default: all.
    pub kinds: Option<Vec<String>>,
    /// At most this many (default 20).
    pub limit: Option<u32>,
}

/// One thing `search` found.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    /// `task`, `doc`, `project` or `person`.
    pub kind: String,
    /// The project it is in; a project's own id for a project.
    pub project: String,
    pub id: String,
    pub title: String,
    /// Where in a doc it matched, or a task's status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(flatten)]
    pub score: Score,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FoundList {
    /// Best first.
    pub hits: Vec<Found>,
}

fn over(project: Option<&str>, everywhere: bool) -> Over<'_> {
    match project {
        Some(p) if !everywhere => Over::One(p),
        _ => Over::Every,
    }
}

fn task_search(board: &Board, ctx: &Ctx<'_>, p: &TaskSearchParams) -> Result<TaskHits, RpcError> {
    let terms = Terms::new(&p.query);
    let mut hits = Vec::new();
    for project in readable(ctx, &over(p.project.as_deref(), p.everywhere))? {
        let key = crate::methods::task::keys::project_key(&project)?;
        ctx.kernel.read(|conn| {
            board.read(conn, &project, |state, waiting| {
                for (id, s) in tasks(state, &terms, p.archived) {
                    if let Some(t) = state.live(&id) {
                        let task = view(&project.id, &key, &id, t, false, waiting.contains(&id));
                        hits.push(TaskHit { task, score: s });
                    }
                }
                Ok(())
            })
        })?;
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.score.score));
    hits.truncate(p.limit.unwrap_or(20) as usize);
    Ok(TaskHits { hits })
}

fn search(board: &Board, ctx: &Ctx<'_>, p: &SearchParams) -> Result<FoundList, RpcError> {
    let terms = Terms::new(&p.query);
    let wants = |kind: &str| p.kinds.as_ref().is_none_or(|k| k.iter().any(|w| w == kind));
    let limit = p.limit.unwrap_or(20) as usize;
    let mut hits: Vec<Found> = Vec::new();
    for project in readable(ctx, &Over::Every)? {
        if wants("project") {
            let text = Text {
                id: &project.id,
                title: &project.name,
                body: &project.path,
                ..Text::default()
            };
            if let Some(s) = score(&terms, &text) {
                hits.push(found(
                    "project",
                    &project,
                    &project.id,
                    &project.name,
                    None,
                    s,
                ));
            }
        }
        if wants("task") {
            ctx.kernel.read(|conn| {
                board.read(conn, &project, |state, _| {
                    for (id, s) in tasks(state, &terms, false) {
                        let t = state.live(&id);
                        let field = |f: &str| {
                            t.and_then(|t| t.value(f))
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        };
                        let title = field("title").unwrap_or_default();
                        hits.push(found("task", &project, &id, &title, field("status"), s));
                    }
                    Ok(())
                })
            })?;
        }
        if wants("doc") {
            docs(ctx, &project, &terms, &p.query, limit, &mut hits)?;
        }
        if wants("person") {
            people(ctx, &project, &terms, &mut hits)?;
        }
    }
    hits.sort_by(|a, b| {
        b.score
            .score
            .cmp(&a.score.score)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.title.cmp(&b.title))
    });
    hits.truncate(limit);
    Ok(FoundList { hits })
}

fn found(
    kind: &str,
    project: &Project,
    id: &str,
    title: &str,
    detail: Option<String>,
    s: Score,
) -> Found {
    Found {
        kind: kind.to_owned(),
        project: project.id.clone(),
        id: id.to_owned(),
        title: title.to_owned(),
        detail,
        score: s,
    }
}

/// Docs, through `doc.search`, re-scored on their title and the section
/// that matched so they rank against tasks; the best section of each doc.
fn docs(
    ctx: &Ctx<'_>,
    project: &Project,
    terms: &Terms,
    query: &str,
    limit: usize,
    hits: &mut Vec<Found>,
) -> Result<(), RpcError> {
    let Some(answer) = allowed(ctx.kernel.call(
        ctx.caller,
        "doc.search",
        json!({ "project": project.id, "query": query, "limit": limit }),
    ))?
    else {
        return Ok(());
    };
    let mut seen: Vec<String> = Vec::new();
    for hit in answer["hits"].as_array().into_iter().flatten() {
        let s = |k: &str| hit[k].as_str().unwrap_or("");
        if seen.iter().any(|d| d == s("doc")) {
            continue;
        }
        let body = format!("{}\n{}", s("heading"), s("snippet"));
        let text = Text {
            id: s("handle"),
            title: s("title"),
            body: &body,
            ..Text::default()
        };
        // `doc.search` found it, so it matched; a word cut from the
        // snippet still counts as found in the body.
        let rescored = score(terms, &text).unwrap_or(Score {
            score: 1,
            matched: Matched::Body,
        });
        let heading = Some(s("heading").to_owned()).filter(|h| !h.is_empty());
        seen.push(s("doc").to_owned());
        hits.push(found(
            "doc",
            project,
            s("doc"),
            s("title"),
            heading,
            rescored,
        ));
    }
    Ok(())
}

/// People in the project's `person` collection, by name and handle only,
/// read through `collection.list` so the caller's access applies.
fn people(
    ctx: &Ctx<'_>,
    project: &Project,
    terms: &Terms,
    hits: &mut Vec<Found>,
) -> Result<(), RpcError> {
    let Some(list) = allowed(ctx.kernel.call(
        ctx.caller,
        "collection.list",
        json!({ "project": project.id, "kind": "person" }),
    ))?
    else {
        return Ok(());
    };
    for item in list["items"].as_array().into_iter().flatten() {
        let id = item["id"].as_str().unwrap_or("");
        let value = &item["item"]["value"];
        let name = ["name", "displayName", "handle"]
            .iter()
            .find_map(|k| value[*k].as_str())
            .unwrap_or(id)
            .to_owned();
        let handle = value["handle"].as_str().unwrap_or("");
        let text = Text {
            id,
            title: &name,
            body: handle,
            ..Text::default()
        };
        if let Some(s) = score(terms, &text) {
            hits.push(found("person", project, id, &name, None, s));
        }
    }
    Ok(())
}

/// A call's answer, or `None` when the caller may not make it: that kind
/// is left out of their search, not an error.
fn allowed(answer: Result<Value, RpcError>) -> Result<Option<Value>, RpcError> {
    match answer {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind == ErrorKind::Forbidden => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "task.search",
            "Search tasks by words, a key or an id, best first.\n\nA key or id typed exactly \
             comes first; then title words, body, comments.",
            move |ctx, p: TaskSearchParams| task_search(&b, ctx, &p),
        )
        .positional(&["query"])
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(|v| {
            render_lines(v, |h| {
                format!(
                    "{}  {}  [{}]",
                    h["task"]["id"].as_str().unwrap_or(""),
                    h["task"]["fields"]["title"].as_str().unwrap_or(""),
                    h["task"]["fields"]["status"].as_str().unwrap_or(""),
                )
            })
        }),
    );
    let b = board.clone();
    table.add(
        method(
            "search",
            "Search tasks, docs, projects and people in every project you can read, in one \
             ranked list.",
            move |ctx, p: SearchParams| search(&b, ctx, &p),
        )
        .positional(&["query"])
        .access(Access::Session)
        .render(|v| {
            render_lines(v, |h| {
                format!(
                    "{:<7} {}  {}",
                    h["kind"].as_str().unwrap_or(""),
                    h["id"].as_str().unwrap_or(""),
                    h["title"].as_str().unwrap_or(""),
                )
            })
        }),
    );
    table.open_to_phone("task.search");
    table.open_to_phone("search");
}

fn render_lines(v: &Value, line: impl Fn(&Value) -> String) -> String {
    let hits = v["hits"].as_array().map(Vec::as_slice).unwrap_or_default();
    if hits.is_empty() {
        return "Nothing found.".into();
    }
    hits.iter().map(line).collect::<Vec<_>>().join("\n")
}
