//! What a milestone dispatch does with each child, decided from values.

use std::collections::BTreeMap;

use runner::milestone_dispatch::{
    Approval, Kid, Seen, Step, approval, order, running_wave, stale, step, waves,
};
use serde_json::json;

fn kid(id: &str, wave: usize, done: bool, ready: bool, live: Option<&str>) -> Kid {
    Kid {
        id: id.into(),
        key: id.to_uppercase(),
        title: id.into(),
        wave,
        done,
        ready,
        live: live.map(str::to_owned),
        updated: "u1".into(),
        body: String::new(),
    }
}

#[test]
fn waves_come_from_blockers_among_siblings_and_ignore_the_rest() {
    let kids = vec![
        json!({ "id": "a", "fields": {} }),
        json!({ "id": "b", "fields": { "blockedBy": ["a"] } }),
        json!({ "id": "c", "fields": { "blockedBy": ["a", "b", "elsewhere"] } }),
        json!({ "id": "d", "fields": { "blockedBy": ["elsewhere"] } }),
    ];
    assert_eq!(waves(&kids), vec![0, 1, 2, 0]);
}

#[test]
fn a_child_starts_only_when_open_unblocked_and_without_a_live_run() {
    assert_eq!(step(&kid("a", 0, false, true, None)), Step::Start);
    assert_eq!(step(&kid("a", 1, false, false, None)), Step::Wait);
    assert_eq!(step(&kid("a", 0, false, true, Some("r-1"))), Step::Skip);
    assert_eq!(step(&kid("a", 0, true, true, None)), Step::Done);
    assert_eq!(step(&kid("a", 0, true, true, Some("r-1"))), Step::Done);
}

#[test]
fn children_start_wave_by_wave_in_listed_order() {
    let kids = vec![
        kid("late", 2, false, false, None),
        kid("first", 0, false, true, None),
        kid("mid", 1, false, false, None),
        kid("second", 0, false, true, None),
    ];
    let ids: Vec<&str> = order(&kids)
        .into_iter()
        .map(|i| kids[i].id.as_str())
        .collect();
    assert_eq!(ids, ["first", "second", "mid", "late"]);
}

#[test]
fn the_running_wave_is_the_lowest_not_done() {
    assert_eq!(running_wave([(true, 0), (false, 1), (false, 2)]), Some(1));
    assert_eq!(running_wave([(true, 0), (true, 1)]), None);
}

#[test]
fn only_a_task_changed_since_its_approval_is_stale() {
    let k = kid("a", 0, false, true, None);
    assert!(!stale(&k, None), "a person's own dispatch is not rechecked");
    let approved = |stamp: &str| BTreeMap::from([("a".to_owned(), stamp.to_owned())]);
    assert!(!stale(&k, Some(&approved("u1"))));
    assert!(stale(&k, Some(&approved("u0"))), "edited since");
    assert!(stale(&k, Some(&BTreeMap::new())), "never approved");
}

#[test]
fn approving_a_held_task_approves_only_the_version_shown() {
    let seen = Seen {
        updated: "u2".into(),
        title: "Build it".into(),
        body: String::new(),
    };
    assert_eq!(approval(&seen, None, "u2"), Approval::Queue("u2".into()));
    assert_eq!(
        approval(&seen, Some("u2"), "u2"),
        Approval::Queue("u2".into())
    );
    assert_eq!(approval(&seen, Some("u1"), "u2"), Approval::NotShown);
    assert_eq!(approval(&seen, Some("u2"), "u3"), Approval::ChangedAgain);
    assert_eq!(approval(&seen, None, "u3"), Approval::ChangedAgain);
}
