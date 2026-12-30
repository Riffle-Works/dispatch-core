//! The field merge, as the old daemon's `linearMerge.test.ts` and
//! `linearMap.test.ts` table it.

use std::collections::BTreeSet;

use integrate::map::{Mapping, priority_to_local, priority_to_remote, state_for, status_for};
use integrate::merge::{
    Action, Base, Input, UNMAPPED, Values, Winner, field_hash, merge_fields, next_base,
    resolve_conflict,
};
use serde_json::{Value, json};

const EARLY: &str = "2026-07-01T00:00:00Z";
const LATE: &str = "2026-07-02T00:00:00Z";

fn base(l: &str, r: &str) -> Base {
    let mut b = Base::default();
    b.local
        .insert("f".into(), field_hash(Some(&Value::from(l))));
    b.remote
        .insert("f".into(), field_hash(Some(&Value::from(r))));
    b
}

#[derive(Default)]
struct Opts {
    local_updated: Option<&'static str>,
    remote_updated: Option<&'static str>,
    dirty: bool,
    unseen: bool,
    /// Which of the sets `pull_only`, `unknown` and `refresh` hold `f`.
    sets: &'static [&'static str],
    no_base_push: Option<&'static str>,
}

fn set(o: &Opts, name: &str) -> BTreeSet<String> {
    let on = o.sets.contains(&name);
    if on {
        ["f".to_owned()].into()
    } else {
        BTreeSet::new()
    }
}

/// The decision for one field `f`, as `(action, conflict)`.
fn decide(l: &str, r: &str, b: Option<&Base>, o: &Opts) -> Vec<(Action, bool)> {
    let local: Values = [("f".to_owned(), Value::from(l))].into();
    let remote: Values = [("f".to_owned(), Value::from(r))].into();
    merge_fields(&Input {
        fields: &["f"],
        local: &local,
        remote: &remote,
        base: b,
        local_updated: o.local_updated.unwrap_or(EARLY),
        remote_updated: o.remote_updated.unwrap_or(LATE),
        local_dirty: o.dirty,
        unseen: o.unseen,
        pull_only: set(o, "pull_only"),
        unknown: set(o, "unknown"),
        refresh: set(o, "refresh"),
        no_base_push: o.no_base_push.map(|f| [f.to_owned()].into()),
    })
    .into_iter()
    .map(|d| (d.action, d.conflict))
    .collect()
}

#[test]
fn the_merge_table() {
    let none = Opts::default();
    let local_newer = Opts {
        local_updated: Some(LATE),
        remote_updated: Some(EARLY),
        ..Opts::default()
    };
    let tie = Opts {
        local_updated: Some(LATE),
        ..Opts::default()
    };
    let a_base = base("a", "a");
    let a = || Some(&a_base);
    assert_eq!(decide("a", "a", a(), &none), [], "neither side moved");
    assert_eq!(decide("mine", "a", a(), &none), [(Action::Push, false)]);
    assert_eq!(decide("a", "theirs", a(), &none), [(Action::Pull, false)]);
    assert_eq!(
        decide("mine", "theirs", a(), &none),
        [(Action::Pull, true)],
        "newer wins"
    );
    assert_eq!(
        decide("mine", "theirs", a(), &local_newer),
        [(Action::Push, true)]
    );
    assert_eq!(
        decide("mine", "theirs", a(), &tie),
        [(Action::Pull, true)],
        "a tie goes to the service"
    );
    assert_eq!(
        decide("same", "same", a(), &none),
        [(Action::Rebase, false)]
    );
    let lossy_base = base("local-shape", "remote-shape");
    let lossy = Some(&lossy_base);
    assert_eq!(
        decide("local-shape", "remote-shape", lossy, &none),
        [],
        "a lossy mapping is never re-sent"
    );
    assert_eq!(
        decide(UNMAPPED, "theirs", a(), &none),
        [(Action::Pull, false)]
    );
    assert_eq!(decide(UNMAPPED, "a", a(), &none), [(Action::Rebase, false)]);
    let pull_only = Opts {
        sets: &["pull_only"],
        ..Opts::default()
    };
    assert_eq!(
        decide("mine", "a", a(), &pull_only),
        [(Action::Rebase, false)]
    );
    let unknown = Opts {
        sets: &["unknown"],
        ..Opts::default()
    };
    assert_eq!(decide("mine", "theirs", a(), &unknown), []);
    let placeholder_base = base(UNMAPPED, "u-new");
    let placeholder = Some(&placeholder_base);
    assert_eq!(decide(UNMAPPED, "u-new", placeholder, &none), []);
    let refresh = Opts {
        sets: &["refresh"],
        ..Opts::default()
    };
    assert_eq!(
        decide(UNMAPPED, "u-new", placeholder, &refresh),
        [(Action::Pull, false)]
    );
    let both = Opts {
        sets: &["refresh", "unknown"],
        ..Opts::default()
    };
    assert_eq!(decide(UNMAPPED, "u-new", placeholder, &both), []);
}

#[test]
fn with_no_base_a_dirty_newer_task_wins_and_says_so() {
    let clean = Opts::default();
    assert_eq!(
        decide("mine", "theirs", None, &clean),
        [(Action::Pull, false)]
    );
    let dirty_newer = Opts {
        dirty: true,
        local_updated: Some(LATE),
        remote_updated: Some(EARLY),
        ..Opts::default()
    };
    assert_eq!(
        decide("mine", "theirs", None, &dirty_newer),
        [(Action::Push, true)]
    );
    let unseen = Opts {
        unseen: true,
        ..dirty_newer
    };
    assert_eq!(
        decide("mine", "theirs", None, &unseen),
        [(Action::Pull, true)],
        "a task the sync never accounted for is not an edit here"
    );
    let dirty_older = Opts {
        dirty: true,
        ..Opts::default()
    };
    assert_eq!(
        decide("mine", "theirs", None, &dirty_older),
        [(Action::Pull, true)]
    );
    let first_contact = Opts {
        no_base_push: Some("other"),
        ..dirty_newer
    };
    assert_eq!(
        decide("mine", "theirs", None, &first_contact),
        [(Action::Pull, false)]
    );
    assert_eq!(decide("x", "x", None, &clean), [(Action::Rebase, false)]);
}

#[test]
fn hashes_ignore_key_order_but_not_array_order() {
    let h = |v: Value| field_hash(Some(&v));
    assert_eq!(h(json!({"a": 1, "b": 2})), h(json!({"b": 2, "a": 1})));
    assert_ne!(h(json!([1, 2])), h(json!([2, 1])));
    assert_eq!(field_hash(None), h(Value::Null));
    assert_ne!(h(json!("")), h(Value::Null));
    assert_ne!(h(json!([])), h(Value::Null));
}

#[test]
fn the_next_base_keeps_what_failed() {
    let prev = Base {
        local: [("a".into(), "old-a".into()), ("b".into(), "old-b".into())].into(),
        remote: [("a".into(), "ra".into()), ("b".into(), "rb".into())].into(),
    };
    let local: Values = [("a".into(), json!(1)), ("b".into(), json!(2))].into();
    let remote: Values = [("a".into(), json!(1)), ("b".into(), json!(3))].into();
    let next = next_base(
        &["a", "b"],
        &local,
        &remote,
        Some(&prev),
        &["b".to_owned()].into(),
    );
    assert_eq!(next.local["a"], field_hash(Some(&json!(1))));
    assert_eq!(next.local["b"], "old-b");
    assert_eq!(next.remote["b"], "rb");
    let none = next_base(&["b"], &local, &remote, None, &["b".to_owned()].into());
    assert_eq!(none, Base::default());
}

#[test]
fn the_newer_side_is_decided_by_time() {
    assert_eq!(resolve_conflict(LATE, EARLY), Winner::Local);
    assert_eq!(resolve_conflict(EARLY, LATE), Winner::Remote);
    assert_eq!(resolve_conflict(LATE, LATE), Winner::None);
    assert_eq!(resolve_conflict("not a time", LATE), Winner::None);
    assert_eq!(
        resolve_conflict("2026-07-01T00:00:00.500Z", "2026-07-01T00:00:00Z"),
        Winner::Local,
        "fractions compare as times, not text"
    );
}

#[test]
fn priorities_and_statuses_map_and_an_unmapped_status_is_not_guessed() {
    assert_eq!(
        ["urgent", "high", "medium", "low", "none"].map(priority_to_remote),
        [1, 2, 3, 4, 0]
    );
    assert_eq!(priority_to_local(9), "none");
    let mapping = Mapping {
        statuses: [("landed".to_owned(), "Done".to_owned())].into(),
        states: vec![
            "Todo".into(),
            "In Review".into(),
            "Review".into(),
            "Done".into(),
        ],
        ..Mapping::default()
    };
    assert_eq!(
        state_for(&mapping, "review").as_deref(),
        Some("Review"),
        "by name"
    );
    assert_eq!(
        state_for(&mapping, "landed").as_deref(),
        Some("Done"),
        "by the map"
    );
    assert_eq!(
        state_for(&mapping, "triaged"),
        None,
        "unmapped, not guessed"
    );
    let model = home::model::StatusModel::default();
    assert_eq!(
        status_for(&mapping, &model, "done").as_deref(),
        Some("landed")
    );
    assert_eq!(status_for(&mapping, &model, "Blocked"), None);
}
