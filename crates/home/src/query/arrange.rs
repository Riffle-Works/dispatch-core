//! Ordering the tasks a filter kept, and grouping them with counts.

use std::cmp::Ordering;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::subject::{Hit, Val, value};
use crate::model::{KINDS, PRIORITIES, STATUS_TYPES};

/// One sort key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sort {
    /// Any field a filter may name. `priority` sorts urgent first and none
    /// last; `status` in the project's order; `manual` by `sortOrder`.
    pub field: String,
    #[serde(default)]
    pub dir: Dir,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Dir {
    #[default]
    Asc,
    Desc,
}

/// One group of tasks: those whose `field` holds `key`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    /// The value grouped on; null for tasks with none (no labels, no
    /// assignee set, ...).
    pub key: Option<String>,
    /// How many matching tasks are in the group, the limit aside.
    pub count: usize,
    /// The group's tasks, as indexes into the answer's `tasks`, in order.
    pub rows: Vec<usize>,
    /// The group split by `subGroup`, when one was asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sub_groups: Vec<Group>,
}

/// Sort `hits` by `keys`, then by `manual` order, then oldest first, then id.
pub fn sort(hits: &mut [Hit], keys: &[Sort]) {
    let tie = [
        Sort {
            field: "manual".into(),
            dir: Dir::Asc,
        },
        Sort {
            field: "created".into(),
            dir: Dir::Asc,
        },
        Sort {
            field: "id".into(),
            dir: Dir::Asc,
        },
    ];
    hits.sort_by(|a, b| {
        keys.iter()
            .chain(&tie)
            .map(|k| compare(a, b, k))
            .find(|o| o.is_ne())
            .unwrap_or(Ordering::Equal)
    });
}

/// `a` against `b` on one key. A task with no value sorts last either way.
fn compare(left: &Hit, right: &Hit, key: &Sort) -> Ordering {
    let (mine, theirs) = (rank(left, &key.field), rank(right, &key.field));
    match (&mine, &theirs) {
        (Rank::None, Rank::None) => Ordering::Equal,
        (Rank::None, _) => Ordering::Greater,
        (_, Rank::None) => Ordering::Less,
        _ => {
            let order = mine.cmp(&theirs);
            if key.dir == Dir::Desc {
                order.reverse()
            } else {
                order
            }
        }
    }
}

/// A place in a short list, as a sort number.
fn place_num(i: usize) -> Rank {
    Rank::Num(f64::from(u32::try_from(i).unwrap_or(u32::MAX)))
}

#[derive(Debug, PartialEq, PartialOrd)]
enum Rank {
    Num(f64),
    Text(String),
    None,
}

impl Rank {
    fn cmp(&self, other: &Rank) -> Ordering {
        self.partial_cmp(other).unwrap_or(Ordering::Equal)
    }
}

fn rank(hit: &Hit, field: &str) -> Rank {
    let place = |list: &[&str], v: &str| list.iter().position(|x| *x == v);
    let v = value(hit, field);
    match (field, &v) {
        ("status", Val::Text(_)) => place_num(hit.facts.status_rank),
        ("priority", Val::Text(p)) => place(PRIORITIES, p).map_or(Rank::None, place_num),
        ("statusType", Val::Text(t)) => place(STATUS_TYPES, t).map_or(Rank::None, place_num),
        (_, Val::Num(n)) => Rank::Num(*n),
        (_, Val::Bool(b)) => Rank::Num(f64::from(u8::from(*b))),
        (_, v) if v.is_empty() => Rank::None,
        (_, v) => Rank::Text(v.display().to_lowercase()),
    }
}

/// Group sorted `hits` on `field`, and each group on `sub`. Only the first
/// `shown` hits are listed in `rows`; counts take every hit. `statuses` is
/// the order of status groups; `empty` adds a group, with no tasks, for each
/// known value no task holds.
pub fn group(
    hits: &[Hit],
    field: &str,
    sub: Option<&str>,
    statuses: &[String],
    empty: bool,
    shown: usize,
) -> Vec<Group> {
    let all: Vec<usize> = (0..hits.len()).collect();
    split(hits, &all, field, sub, statuses, empty, shown)
}

fn split(
    hits: &[Hit],
    within: &[usize],
    field: &str,
    sub: Option<&str>,
    statuses: &[String],
    empty: bool,
    shown: usize,
) -> Vec<Group> {
    let mut groups: Vec<(Option<String>, Vec<usize>)> = Vec::new();
    if empty {
        for key in known(field, statuses) {
            groups.push((Some(key), Vec::new()));
        }
    }
    for &i in within {
        for key in keys(&hits[i], field) {
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, members)) => members.push(i),
                None => groups.push((key, vec![i])),
            }
        }
    }
    let order = known(field, statuses);
    groups.sort_by(|(a, _), (b, _)| key_order(a.as_ref(), b.as_ref(), &order));
    groups
        .into_iter()
        .map(|(key, members)| Group {
            key,
            count: members.len(),
            rows: members.iter().copied().filter(|&i| i < shown).collect(),
            sub_groups: match sub {
                Some(s) => split(hits, &members, s, None, statuses, empty, shown),
                None => Vec::new(),
            },
        })
        .collect()
}

/// The groups a task falls in: one per list item, else its one value.
fn keys(hit: &Hit, field: &str) -> Vec<Option<String>> {
    match value(hit, field) {
        Val::Texts(ts) if !ts.is_empty() => ts.into_iter().map(Some).collect(),
        Val::Null | Val::Texts(_) => vec![None],
        Val::Text(t) if t.is_empty() => vec![None],
        v => vec![Some(v.display())],
    }
}

/// The values a field may hold, in their order, where the core knows them.
fn known(field: &str, statuses: &[String]) -> Vec<String> {
    let owned = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect();
    match field {
        "status" => statuses.to_vec(),
        "priority" => owned(PRIORITIES),
        "statusType" => owned(STATUS_TYPES),
        "kind" => owned(KINDS),
        _ => Vec::new(),
    }
}

/// Known values in their order, then the rest by name, then no value.
fn key_order(a: Option<&String>, b: Option<&String>, order: &[String]) -> Ordering {
    let place = |k: Option<&String>| match k {
        None => (2, usize::MAX, String::new()),
        Some(k) => match order.iter().position(|o| o == k) {
            Some(i) => (0, i, String::new()),
            None => (1, 0, k.to_lowercase()),
        },
    };
    place(a).cmp(&place(b))
}
