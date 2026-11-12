//! The daily digest: what changed since a moment (a day ago by default),
//! what is at risk now, and who should hear about each risk. The board keeps
//! no history of when a status changed, so "completed since" means "in a
//! completed status and touched since", read from the `updated` stamp.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Serialize;

use crate::assess::compare_tasks;
use crate::dates;
use crate::index::{Item, Plan};
use crate::notices::Notice;

/// A task as the digest names it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Mention {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
    pub assignee: Option<String>,
    pub project: Option<String>,
    pub milestone: Option<String>,
}

/// What moved since `since`, each list in task order.
#[derive(Debug, Clone, PartialEq, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Changed {
    pub created: Vec<Mention>,
    pub completed: Vec<Mention>,
    pub canceled: Vec<Mention>,
    /// Touched and now in a started status.
    pub started: Vec<Mention>,
    /// Touched, and in none of the lists above.
    pub updated: Vec<Mention>,
}

/// The notices one person is told about, by subject.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonDigest {
    pub person: String,
    pub notices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Digest {
    pub today: String,
    /// The moment "changed" counts from, in milliseconds since the epoch.
    pub since_ms: i64,
    pub changed: Changed,
    /// What is at risk now, most urgent first.
    pub notices: Vec<Notice>,
    /// Each recipient's notices, by name.
    pub people: Vec<PersonDigest>,
}

fn mention(item: &Item) -> Mention {
    Mention {
        id: item.id.clone(),
        title: item.title.clone(),
        kind: item.kind.clone(),
        status: item.status.clone(),
        assignee: item.assignee.clone(),
        project: item.project.clone(),
        milestone: item.milestone.clone(),
    }
}

/// What changed since `since_ms`.
pub fn changed(plan: &Plan, since_ms: i64) -> Changed {
    let after = |raw: &str| dates::instant_ms(raw).is_some_and(|ms| ms >= since_ms);
    let mut touched: Vec<&Item> = plan.items.values().filter(|i| after(&i.updated)).collect();
    touched.sort_by(|a, b| compare_tasks(a, b));
    let mut out = Changed::default();
    for item in touched {
        let list = if after(&item.created) {
            &mut out.created
        } else {
            match item.state.as_str() {
                "completed" => &mut out.completed,
                "canceled" => &mut out.canceled,
                "started" => &mut out.started,
                _ => &mut out.updated,
            }
        };
        list.push(mention(item));
    }
    out
}

/// The digest of `notices` and what changed since `since_ms`.
pub fn digest(plan: &Plan, notices: Vec<Notice>, since_ms: i64) -> Digest {
    let mut people: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for n in &notices {
        for who in &n.recipients {
            people
                .entry(who.clone())
                .or_default()
                .push(n.subject.clone());
        }
    }
    Digest {
        today: plan.today.clone(),
        since_ms,
        changed: changed(plan, since_ms),
        notices,
        people: people
            .into_iter()
            .map(|(person, notices)| PersonDigest { person, notices })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::allocation::{Ready, allocate};
    use crate::assess::assess_all;
    use crate::fixture::{NOW_MS, plan};
    use crate::notices::notices;

    #[test]
    fn changes_since_a_day_ago_are_sorted_into_what_happened() {
        let old = "2026-10-01T09:00:00.000Z";
        let plan = plan(&[
            json!({ "id": "new", "created": "2026-10-26T08:00:00.000Z" }),
            json!({ "id": "done", "status": "landed", "created": old }),
            json!({ "id": "gone", "status": "dropped", "created": old }),
            json!({ "id": "going", "status": "working", "created": old }),
            json!({ "id": "edited", "status": "ready", "created": old }),
            json!({ "id": "quiet", "created": old, "updated": old }),
        ]);
        let c = changed(&plan, NOW_MS - dates::DAY_MS);
        let ids = |l: &[Mention]| l.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&c.created), ["new"]);
        assert_eq!(ids(&c.completed), ["done"]);
        assert_eq!(ids(&c.canceled), ["gone"]);
        assert_eq!(ids(&c.started), ["going"]);
        assert_eq!(ids(&c.updated), ["edited"]);
    }

    #[test]
    fn each_recipient_gets_the_subjects_they_are_told_about() {
        let mut p = plan(&[
            json!({ "id": "p", "kind": "project", "status": "working", "assignee": "human:l" }),
            json!({ "id": "m", "kind": "milestone", "parent": "p", "dueDate": "2026-10-20",
                    "body": "Done means: x" }),
            json!({ "id": "t", "parent": "m", "status": "ready" }),
        ]);
        p.settings.watchers = vec!["human:w".into()];
        let a = assess_all(&p);
        let n = notices(&p, &a, &allocate(&p, &a, &Ready("ready")));
        let d = digest(&p, n, NOW_MS);
        let people: Vec<(&str, Vec<String>)> = d
            .people
            .iter()
            .map(|x| (x.person.as_str(), x.notices.clone()))
            .collect();
        assert_eq!(
            people,
            [
                ("human:l", vec!["m".to_owned()]),
                ("human:w", vec!["m".to_owned()])
            ]
        );
        assert_eq!(d.today, "2026-10-26");
    }
}
