//! What the Overseer proposes for a task in triage (K3): labels, an
//! assignee, a parent and likely duplicates, read from the tasks most like
//! it. Pure: a board in, a proposal out. A proposal changes nothing until
//! a person accepts it or a grant lets the Overseer apply it.
//!
//! Lane K owns this file; `methods/triage` includes it, since the
//! Overseer's own module list is not the lane's to edit.

use std::collections::{BTreeMap, BTreeSet};

use home::Board;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

/// How alike two tasks' words must be to count as a duplicate.
pub const DUPLICATE: f64 = 0.5;
/// How alike they must be for their labels and people to count.
pub const SIMILAR: f64 = 0.2;
/// How many similar tasks are weighed.
const NEAREST: usize = 5;

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Alike {
    pub id: String,
    pub title: String,
    /// 0 to 1: the share of words the two have in common.
    pub score: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    /// Labels on similar tasks.
    pub labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    /// The container most similar tasks sit in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Likely duplicates, most alike first.
    pub duplicates: Vec<Alike>,
    /// The similar tasks weighed, most alike first.
    pub similar: Vec<Alike>,
}

fn text<'b>(t: &'b home::Task, f: &str) -> &'b str {
    t.value(f).and_then(Value::as_str).unwrap_or_default()
}

/// A task's words of three letters or more, lowercased.
fn words(t: &home::Task) -> BTreeSet<String> {
    format!("{} {}", text(t, "title"), text(t, "body"))
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(str::to_lowercase)
        .collect()
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let both = a.intersection(b).count();
    let either = a.union(b).count();
    if either == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let score = both as f64 / either as f64;
    score
}

/// The most common value, with ties to the most similar task's.
fn most<'a>(values: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for (rank, v) in values.enumerate() {
        let e = counts.entry(v).or_insert((0, rank));
        e.0 += 1;
    }
    counts
        .into_iter()
        .max_by(|a, b| a.1.0.cmp(&b.1.0).then_with(|| b.1.1.cmp(&a.1.1)))
        .map(|(v, _)| v.to_owned())
}

/// What to propose for `id`, from the other live tasks on the board.
pub fn suggest(board: &Board, id: &str) -> Option<Suggestion> {
    let task = board.live(id)?;
    let mine = words(task);
    let mut alike: Vec<(f64, &str, &home::Task)> = board
        .tasks
        .iter()
        .filter(|(other, t)| *other != id && !t.removed)
        .map(|(other, t)| (jaccard(&mine, &words(t)), other.as_str(), t))
        .filter(|(score, _, _)| *score >= SIMILAR)
        .collect();
    alike.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    alike.truncate(NEAREST);
    let view = |(score, other, t): &(f64, &str, &home::Task)| Alike {
        id: (*other).to_owned(),
        title: text(t, "title").to_owned(),
        score: (score * 100.0).round() / 100.0,
    };
    let has =
        |f: &str| !matches!(task.value(f), None | Some(Value::Null)) && text(task, f) != "none";
    let mut labels = BTreeSet::new();
    for (_, _, t) in &alike {
        if let Some(list) = t.value("labels").and_then(Value::as_array) {
            labels.extend(list.iter().filter_map(Value::as_str).map(str::to_owned));
        }
    }
    if let Some(own) = task.value("labels").and_then(Value::as_array) {
        for l in own.iter().filter_map(Value::as_str) {
            labels.remove(l);
        }
    }
    Some(Suggestion {
        labels: labels.into_iter().collect(),
        assignee: if has("assignee") {
            None
        } else {
            most(
                alike
                    .iter()
                    .map(|(_, _, t)| text(t, "assignee"))
                    .filter(|a| !a.is_empty() && *a != "none"),
            )
        },
        parent: if has("parent") {
            None
        } else {
            most(
                alike
                    .iter()
                    .map(|(_, _, t)| text(t, "parent"))
                    .filter(|p| !p.is_empty()),
            )
        },
        duplicates: alike
            .iter()
            .filter(|a| a.0 >= DUPLICATE)
            .map(view)
            .collect(),
        similar: alike.iter().map(view).collect(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn board(tasks: &[Value]) -> Board {
        let mut board = Board::default();
        for t in tasks {
            let fields = t
                .as_object()
                .unwrap()
                .iter()
                .filter(|(k, _)| *k != "id")
                .map(|(k, v)| {
                    (
                        k.clone(),
                        home::FieldState {
                            value: v.clone(),
                            rev: 1,
                            actor: "test".into(),
                        },
                    )
                })
                .collect();
            board.tasks.insert(
                t["id"].as_str().unwrap().to_owned(),
                home::Task {
                    fields,
                    records: Vec::new(),
                    removed: false,
                },
            );
        }
        board
    }

    // K3, test first: suggestions come from similar tasks and change
    // nothing on the board.
    #[test]
    fn suggestions_come_from_similar_tasks() {
        let b = board(&[
            json!({ "id": "t-new", "title": "Login page crashes on Safari", "status": "triage" }),
            json!({ "id": "t-1", "title": "Login page crashes on Safari mobile", "labels": ["bug", "web"], "assignee": "human:bob", "parent": "e-auth" }),
            json!({ "id": "t-2", "title": "Login page slow", "labels": ["perf"], "assignee": "human:bob", "parent": "e-auth" }),
            json!({ "id": "t-3", "title": "Billing export to CSV", "labels": ["billing"], "assignee": "human:cy" }),
        ]);
        let before = b.clone();
        let s = suggest(&b, "t-new").unwrap();
        assert_eq!(s.labels, vec!["bug", "perf", "web"]);
        assert_eq!(s.assignee.as_deref(), Some("human:bob"));
        assert_eq!(s.parent.as_deref(), Some("e-auth"));
        assert_eq!(
            s.duplicates
                .iter()
                .map(|d| d.id.as_str())
                .collect::<Vec<_>>(),
            vec!["t-1"]
        );
        assert!(s.similar.iter().all(|a| a.id != "t-3"));
        assert_eq!(b, before);
        assert_eq!(suggest(&b, "t-404"), None);
    }
}
