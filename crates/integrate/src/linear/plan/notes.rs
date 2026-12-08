//! What hangs off an issue: its links (the issue's own URL and its
//! attachments) and its comments, as the sync's fenced records.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::issues::Ids;
use super::{Count, Plan, Step};
use crate::linear::export::Export;

/// Each attachment and the issue's own Linear URL, as titled links.
pub(super) fn links(export: &Export, ids: &Ids<'_>, out: &mut Plan) {
    let mut planned = 0;
    let mut total = 0;
    for issue in &export.issues {
        let Some(task) = ids.issues.get(&issue.id) else {
            continue;
        };
        let have: BTreeSet<String> = ids
            .current(task)
            .and_then(|t| t.fields.get("links"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|l| l["url"].as_str().map(str::to_owned))
            .collect();
        let own = (!issue.url.is_empty()).then(|| {
            let title = if export.is_linear() {
                format!("Linear {}", issue.identifier)
            } else {
                issue.identifier.clone()
            };
            (issue.url.clone(), title)
        });
        let all = own.into_iter().chain(
            issue
                .attachments
                .iter()
                .map(|a| (a.url.clone(), a.title.clone())),
        );
        for (url, title) in
            all.filter(|(u, _)| u.starts_with("https://") || u.starts_with("http://"))
        {
            total += 1;
            if !have.contains(&url) {
                planned += 1;
                out.steps.push(Step::Link {
                    id: task.clone(),
                    url,
                    title,
                });
            }
        }
    }
    out.counts.insert(
        "links".into(),
        Count {
            linear: total,
            present: total - planned,
            planned,
        },
    );
}

/// Comments as the sync's fenced records, roots before replies, each
/// keyed by its Linear id so it is written once.
pub(super) fn comments(
    export: &Export,
    ids: &Ids<'_>,
    people: &BTreeMap<String, String>,
    out: &mut Plan,
) {
    let (mut total, mut present, mut planned) = (0, 0, 0);
    for issue in &export.issues {
        let Some(task) = ids.issues.get(&issue.id) else {
            continue;
        };
        let held = ids
            .current(task)
            .map(|t| t.comments.clone())
            .unwrap_or_default();
        let mut ordered: Vec<_> = issue.comments.iter().collect();
        ordered.sort_by_key(|c| (c.parent.is_some(), c.created_at.clone()));
        for c in ordered {
            total += 1;
            let ext = format!("linear-comment:{}", c.id);
            if held.contains(&ext) {
                present += 1;
                continue;
            }
            planned += 1;
            let author = c.user_name.clone().unwrap_or_else(|| "someone".into());
            let mut entry = json!({
                "body": c.body,
                "author": author,
                "source": export.source_word(),
                "external": ext,
                "untrusted": true,
                "at": c.created_at,
            });
            if let Some(handle) = c.user.as_ref().and_then(|u| people.get(u)) {
                entry["person"] = Value::from(handle.as_str());
            }
            if let Some(p) = &c.parent {
                entry["replyTo"] = Value::from(format!("linear-comment:{p}"));
            }
            if !c.reactions.is_empty() {
                let r: serde_json::Map<String, Value> = c
                    .reactions
                    .iter()
                    .map(|(e, n)| (e.clone(), Value::from(*n)))
                    .collect();
                entry["reactions"] = Value::Object(r);
            }
            out.steps.push(Step::Comment {
                id: task.clone(),
                entry,
            });
        }
    }
    out.counts.insert(
        "comments".into(),
        Count {
            linear: total,
            present,
            planned,
        },
    );
}
