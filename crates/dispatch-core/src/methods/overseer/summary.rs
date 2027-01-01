//! `overseer.attention`'s summary: what waits on the person in a few
//! lines, each thing named as people name it (a task's key and title, its
//! project's name), never by internal ids. Values in, values out.

use super::Item;
use super::flag::Waiting;
use super::words::one_line;

/// What a waiting item is about, in a few words.
fn about(w: &Waiting) -> String {
    let gate = w.gate_type.as_deref().unwrap_or("approval");
    let words = match w.kind.as_str() {
        "gate" => format!("waits on a {gate} gate"),
        "question" => "asks a question".to_owned(),
        "checks-failed" => "failed its checks".to_owned(),
        super::flag::UNFINISHED => "stopped before it was done".to_owned(),
        "pr" => "has a pull request open".to_owned(),
        "pr-feedback" => "has review comments its agent is fixing".to_owned(),
        "pr-moved" => "has a pull request that changed under a merge".to_owned(),
        "landed" => "merged and landed".to_owned(),
        "reported" => "finished with a report".to_owned(),
        "closed" => "had its pull request closed unmerged".to_owned(),
        "review" => "is ready to merge".to_owned(),
        "security" => "has high security findings".to_owned(),
        "failed" => "failed".to_owned(),
        "request" => "an agent asks for a task".to_owned(),
        _ => return one_line(&w.todo, 200),
    };
    let choices = if w.choices.is_empty() {
        String::new()
    } else {
        format!(" ({})", w.choices.join(", "))
    };
    format!("{words}{choices}")
}

/// What an item's names make of it: "APP-4 Connectors in dispatch-app".
fn named(key: Option<&str>, title: Option<&str>, project: Option<&str>) -> Option<String> {
    let task = match (key, title.filter(|t| !t.is_empty())) {
        (Some(k), Some(t)) => format!("{k} {}", one_line(t, 80)),
        (Some(k), None) => k.to_owned(),
        (None, Some(t)) => one_line(t, 80),
        (None, None) => return None,
    };
    Some(match project {
        Some(p) => format!("{task} in {}", one_line(p, 60)),
        None => task,
    })
}

/// The summary of what waits: one line per item, then each task in review.
pub fn attention(reviews: &[Item], items: &[Waiting]) -> String {
    let mut lines = Vec::new();
    for w in items {
        let n = w.names.as_ref();
        let who = named(
            n.and_then(|n| n.key.as_deref()),
            n.and_then(|n| n.title.as_deref()),
            n.and_then(|n| n.project.as_deref()),
        );
        let who = who
            .or_else(|| n.and_then(|n| n.label.clone()).map(|l| one_line(&l, 80)))
            .unwrap_or_else(|| "A session".to_owned());
        lines.push(format!("- {who}: {}", about(w)));
    }
    for r in reviews {
        let who = named(r.key.as_deref(), Some(&r.title), Some(&r.project_name))
            .unwrap_or_else(|| "A task".to_owned());
        lines.push(format!("- {who}: {}", r.why));
    }
    if lines.is_empty() {
        return "Nothing waits on your person.".into();
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::methods::overseer::flag::{self, NAMES_SOURCE, Names, RunRef, RunView};

    #[test]
    fn the_attention_summary_names_tasks_by_key_and_title_not_ids() {
        let r = RunRef {
            id: "r-8438f9f9".into(),
            project: "p-939854".into(),
            task: "t-30046c1c".into(),
            key: Some("APP-4".into()),
            project_name: Some("dispatch-app".into()),
        };
        let mut failed = flag::run(
            &r,
            &RunView {
                state: "failed".into(),
                ..RunView::default()
            },
        )
        .remove(0);
        failed.names = Some(Names {
            source: NAMES_SOURCE.into(),
            key: Some("APP-4".into()),
            title: Some("Connectors".into()),
            project: Some("dispatch-app".into()),
            ..Names::default()
        });
        let review = Item {
            project: "p-939854".into(),
            project_name: "dispatch-app".into(),
            task: "t-11aa22bb".into(),
            key: Some("APP-5".into()),
            title: "Sidebar pins".into(),
            why: "in review".into(),
            claimed_by: None,
        };
        let text = attention(&[review], &[failed]);
        assert_eq!(
            text,
            "- APP-4 Connectors in dispatch-app: failed (retry, dismiss)\n\
             - APP-5 Sidebar pins in dispatch-app: in review"
        );
        for id in ["r-8438f9f9", "p-939854", "t-30046c1c", "t-11aa22bb"] {
            assert!(!text.contains(id), "{id} in {text}");
        }
        assert_eq!(attention(&[], &[]), "Nothing waits on your person.");
    }
}
