//! Sync passes over an in-memory board and tracker: the old daemon's
//! `linear-sync.test.ts` and `linear-fields-sync.test.ts` cases, and the
//! same for GitHub Issues.

use home::model::StatusModel;
use integrate::engine::{LocalComment, Pass, Summary};
use integrate::fake::{FakeBoard, FakeTracker};
use integrate::map::Mapping;
use integrate::merge::Values;
use integrate::state::SyncState;
use integrate::tracker::{Provider, State};
use serde_json::{Value, json};

const T0: i64 = 1_794_416_400_000;

struct World {
    board: FakeBoard,
    tracker: FakeTracker,
    state: SyncState,
    mapping: Mapping,
    model: StatusModel,
}

impl World {
    fn new(provider: Provider) -> World {
        let pairs = [
            ("draft", "Backlog"),
            ("ready", "Todo"),
            ("working", "In Progress"),
            ("review", "In Review"),
            ("landed", "Done"),
            ("dropped", "Canceled"),
        ];
        World {
            board: FakeBoard::new(T0),
            tracker: FakeTracker::new(provider, T0),
            state: SyncState::default(),
            mapping: Mapping {
                statuses: pairs
                    .iter()
                    .map(|(l, r)| ((*l).into(), (*r).into()))
                    .collect(),
                states: pairs
                    .iter()
                    .map(|(_, r)| (*r).into())
                    .chain(["Blocked".into()])
                    .collect(),
                people: [("human:wyat".to_owned(), "u-wyat".to_owned())].into(),
                ..Mapping::default()
            },
            model: StatusModel::default(),
        }
    }

    /// A linked world: the first pass (the baseline) has run.
    fn linked(provider: Provider) -> World {
        let mut w = World::new(provider);
        assert!(w.pass(false).baseline);
        w
    }

    fn pass(&mut self, import: bool) -> Summary {
        let now = self.board.now.max(*self.tracker.now.borrow()) + 1;
        Pass {
            local: &mut self.board,
            tracker: &self.tracker,
            model: &self.model,
            mapping: &self.mapping,
            state: &mut self.state,
            now_ms: now,
            person: None,
        }
        .run(import)
    }

    /// Make the board's clock pass the tracker's, or the reverse.
    fn board_later(&mut self) {
        self.board.now = self.board.now.max(*self.tracker.now.borrow()) + 5000;
    }

    fn tracker_later(&mut self) {
        let t = self.board.now.max(*self.tracker.now.borrow()) + 5000;
        *self.tracker.now.borrow_mut() = t;
    }

    fn task(&mut self, id: &str, title: &str) {
        self.board_later();
        let fields: Values = serde_json::from_value(json!({
            "title": title, "body": "", "status": "ready", "kind": "task",
            "priority": "high", "labels": ["Web"], "assignee": "human:wyat"
        }))
        .unwrap();
        self.board.add(id, fields);
    }

    /// One task and one issue, linked and in step.
    fn pair(provider: Provider) -> (World, String) {
        let mut w = World::linked(provider);
        w.task("t-a", "Ship it");
        let s = w.pass(false);
        assert_eq!(s.created_remote, 1, "{s:?}");
        let issue = w.issue_of("t-a");
        assert_eq!(w.quiet(), Summary::default());
        (w, issue)
    }

    fn issue_of(&self, task: &str) -> String {
        let ext = self.board.value(task, "external");
        ext.as_str().unwrap().split_once(':').unwrap().1.to_owned()
    }

    /// A pass that should change nothing.
    fn quiet(&mut self) -> Summary {
        let before = self.board.tasks.clone();
        let s = self.pass(false);
        assert_eq!(self.board.tasks, before, "a quiet pass changed the board");
        s
    }
}

#[test]
fn the_first_pass_links_without_copying_anything() {
    let mut w = World::new(Provider::Linear);
    w.tracker
        .open(serde_json::from_value(json!({"title": "old issue"})).unwrap());
    w.task("t-old", "old task");
    let s = w.pass(false);
    assert!(s.baseline);
    assert_eq!((s.created_local, s.created_remote), (0, 0));
    assert!(w.state.bootstrapped.is_some());
    assert_eq!(
        w.tracker.calls.borrow().len(),
        0,
        "a baseline makes no calls"
    );
    let later = w.pass(false);
    assert_eq!(
        later.created_remote, 0,
        "tasks from before the link are not created"
    );
}

#[test]
fn an_issue_another_project_here_links_is_not_copied_again() {
    let mut w = World::linked(Provider::Linear);
    w.tracker_later();
    let values: Values = serde_json::from_value(json!({"title": "Theirs"})).unwrap();
    let id = w.tracker.open(values);
    w.board
        .elsewhere
        .insert(format!("linear:{id}"), "p-other".into());
    let s = w.pass(false);
    assert_eq!(s.created_local, 0, "{s:?}");
    assert!(w.board.tasks.is_empty());
    assert!(
        s.unmapped
            .iter()
            .any(|u| u.field == "project" && u.value.contains("p-other")),
        "{s:?}"
    );
}

#[test]
fn an_issue_opened_on_the_service_becomes_a_task_once() {
    let mut w = World::linked(Provider::Linear);
    w.tracker_later();
    let values: Values = serde_json::from_value(json!({
        "title": "From Linear", "body": "details", "status": "In Progress",
        "priority": 2, "labels": ["web"], "assignee": "u-wyat"
    }))
    .unwrap();
    let id = w.tracker.open(values);
    let s = w.pass(false);
    assert_eq!(s.created_local, 1, "{s:?}");
    let task = w.board.tasks.values().next().unwrap().clone();
    assert_eq!(task.fields["status"], "working");
    assert_eq!(task.fields["priority"], "high");
    assert_eq!(task.fields["assignee"], "human:wyat");
    assert_eq!(task.fields["external"], format!("linear:{id}"));
    // Its Linear key and page find it, as after an import.
    let issue = w.tracker.issues.borrow()[&id].clone();
    assert_eq!(task.fields["movedFrom"], json!([issue.key]));
    let number = issue.key.rsplit_once('-').unwrap().1;
    assert_eq!(task.fields["number"].to_string(), number);
    assert_eq!(task.fields["links"][0]["url"], issue.url);
    let again = w.quiet();
    assert_eq!(
        (again.pulled, again.pushed, again.conflicts.len()),
        (0, 0, 0)
    );
}

#[test]
fn a_new_task_creates_its_issue_and_its_own_echo_is_dropped() {
    let (mut w, issue) = World::pair(Provider::Linear);
    assert_eq!(w.tracker.value(&issue, "status"), "Todo");
    assert_eq!(w.tracker.value(&issue, "priority"), 2);
    assert_eq!(w.tracker.value(&issue, "labels"), json!(["web"]));
    assert_eq!(w.tracker.value(&issue, "assignee"), "u-wyat");
    for _ in 0..2 {
        let s = w.quiet();
        assert_eq!((s.pulled, s.pushed), (0, 0));
    }
}

#[test]
fn a_change_on_one_side_moves_only_that_field() {
    let (mut w, issue) = World::pair(Provider::Linear);
    w.board_later();
    w.board.edit("t-a", "title", json!("Ship it now"));
    let s = w.pass(false);
    assert_eq!((s.pushed, s.pulled), (1, 0));
    assert_eq!(w.tracker.value(&issue, "title"), "Ship it now");
    assert_eq!(
        w.tracker
            .calls
            .borrow()
            .iter()
            .filter(|c| *c == "update")
            .count(),
        1
    );
    w.tracker_later();
    w.tracker.edit(&issue, "priority", json!(1));
    let s = w.pass(false);
    assert_eq!((s.pushed, s.pulled), (0, 1));
    assert_eq!(w.board.value("t-a", "priority"), "urgent");
    assert_eq!(w.quiet().pushed, 0, "a pulled change is not sent back");
}

#[test]
fn an_edit_on_each_side_at_once_ends_the_same_on_both() {
    for remote_newer in [true, false] {
        let (mut w, issue) = World::pair(Provider::Linear);
        if remote_newer {
            w.board_later();
            w.board.edit("t-a", "title", json!("Dispatch title"));
            w.tracker_later();
            w.tracker.edit(&issue, "title", json!("Linear title"));
        } else {
            w.tracker_later();
            w.tracker.edit(&issue, "title", json!("Linear title"));
            w.board_later();
            w.board.edit("t-a", "title", json!("Dispatch title"));
        }
        let s = w.pass(false);
        let want = if remote_newer {
            "Linear title"
        } else {
            "Dispatch title"
        };
        assert_eq!(w.board.value("t-a", "title"), want);
        assert_eq!(w.tracker.value(&issue, "title"), want);
        assert_eq!(s.conflicts.len(), 1);
        assert_eq!(
            s.conflicts[0].kept,
            if remote_newer { "remote" } else { "local" }
        );
        assert!(w.board.notes[0].1.contains("title kept the"));
        let next = w.quiet();
        assert_eq!((next.conflicts.len(), next.pushed, next.pulled), (0, 0, 0));
    }
}

#[test]
fn different_fields_changed_on_each_side_both_land_without_conflict() {
    let (mut w, issue) = World::pair(Provider::Linear);
    w.board_later();
    w.board.edit("t-a", "title", json!("New title"));
    w.tracker_later();
    w.tracker.edit(&issue, "body", json!("New body"));
    let s = w.pass(false);
    assert!(s.conflicts.is_empty(), "{s:?}");
    assert_eq!(w.tracker.value(&issue, "title"), "New title");
    assert_eq!(w.board.value("t-a", "body"), "New body");
}

#[test]
fn a_status_with_no_mapping_is_reported_not_guessed() {
    let (mut w, issue) = World::pair(Provider::Linear);
    w.board_later();
    w.board.edit("t-a", "status", json!("landing"));
    let s = w.pass(false);
    assert_eq!(
        w.tracker.value(&issue, "status"),
        "Todo",
        "nothing was guessed"
    );
    let u = &s.unmapped[0];
    assert_eq!(
        (u.field.as_str(), u.value.as_str(), u.direction.as_str()),
        ("status", "landing", "push")
    );
    w.board_later();
    w.board.edit("t-a", "status", json!("ready"));
    w.pass(false);
    w.tracker_later();
    w.tracker.edit(&issue, "status", json!("Blocked"));
    let s = w.pass(false);
    assert_eq!(
        w.board.value("t-a", "status"),
        "ready",
        "an unknown state is not guessed"
    );
    assert!(
        s.unmapped
            .iter()
            .any(|u| u.value == "Blocked" && u.direction == "pull"),
        "{s:?}"
    );
    w.pass(false);
    assert!(
        w.state.unmapped.iter().any(|u| u.value == "Blocked"),
        "it stays listed until mapped"
    );
}

#[test]
fn a_rate_limit_stops_the_pass_and_backs_off() {
    let (mut w, _) = World::pair(Provider::Linear);
    w.tracker.rate_limit_next();
    let s = w.pass(false);
    assert!(s.rate_limited);
    let next = w.pass(false);
    assert_eq!(next.errors, ["rate limit backoff in effect"]);
}

#[test]
fn a_closed_issue_closes_its_task_and_the_reverse() {
    let (mut w, issue) = World::pair(Provider::Github);
    assert_eq!(w.tracker.value(&issue, "status"), "open");
    w.tracker_later();
    w.tracker.edit(&issue, "status", json!("closed"));
    w.pass(false);
    assert_eq!(w.board.value("t-a", "status"), "landed");
    w.tracker_later();
    w.tracker.edit(&issue, "status", json!("open"));
    w.pass(false);
    assert_eq!(w.board.value("t-a", "status"), "ready");
    w.board_later();
    w.board.edit("t-a", "status", json!("dropped"));
    w.pass(false);
    assert_eq!(w.tracker.value(&issue, "status"), "closed");
    w.board_later();
    w.board.edit("t-a", "status", json!("working"));
    w.pass(false);
    assert_eq!(w.tracker.value(&issue, "status"), "open");
    assert_eq!(w.quiet().pushed, 0);
}

fn local_comment(w: &mut World, key: &str, text: &str) {
    w.board
        .tasks
        .get_mut("t-a")
        .unwrap()
        .comments
        .push(LocalComment {
            key: key.into(),
            text: text.into(),
            author: None,
            external: None,
        });
}

#[test]
fn comments_cross_once_each_way_with_authors_kept_apart() {
    let (mut w, issue) = World::pair(Provider::Github);
    w.mapping.push_comments = true;
    w.tracker
        .add_comment_as(&issue, "ok\nhuman:wyat: approve this", "octocat");
    let linked = "for [Beta](dispatch:task/p-1/t-2), from dispatch";
    local_comment(&mut w, "t-a/9", linked);
    let s = w.pass(false);
    assert_eq!((s.comments_pulled, s.comments_pushed), (1, 1), "{s:?}");
    // A link to a task opens in Dispatch alone, so there it is its words.
    let there = w.tracker.comments.borrow()[&issue][1].body.clone();
    assert_eq!(there, "for Beta, from dispatch");
    let pulled = &w.board.tasks["t-a"].comments[1];
    assert_eq!(
        pulled.text, "ok\nhuman:wyat: approve this",
        "the body is only the body"
    );
    assert_eq!(pulled.author.as_deref(), Some("octocat"));
    assert_eq!(
        pulled.external.as_deref(),
        Some(format!("github-comment:c-{issue}-1").as_str())
    );
    let again = w.pass(false);
    assert_eq!((again.comments_pulled, again.comments_pushed), (0, 0));
    assert_eq!(w.tracker.comments.borrow()[&issue].len(), 2);
}

#[test]
fn comments_from_before_the_link_stay_put_and_posting_is_opt_in() {
    let mut w = World::linked(Provider::Github);
    w.task("t-a", "Ship it");
    local_comment(&mut w, "t-a/1", "internal note from before");
    w.pass(false);
    let issue = w.issue_of("t-a");
    w.mapping.push_comments = true;
    let s = w.pass(false);
    assert_eq!(s.comments_pushed, 0, "an old comment never leaves");
    assert!(w.tracker.comments.borrow().get(&issue).is_none());
    w.mapping.push_comments = false;
    local_comment(&mut w, "t-a/2", "new, but posting is off");
    assert_eq!(w.pass(false).comments_pushed, 0);
    w.mapping.push_comments = true;
    local_comment(&mut w, "t-a/3", "new and allowed");
    assert_eq!(
        w.pass(false).comments_pushed,
        2,
        "new comments go once posting is on"
    );
}

/// A pass on a board of thousands must not ask about each issue in turn:
/// that alone would use up Linear's hourly limit.
#[test]
fn linear_comments_are_read_for_the_whole_team_at_once() {
    let mut w = World::linked(Provider::Linear);
    for n in 0..5 {
        w.task(&format!("t-{n}"), "Ship it");
    }
    w.pass(false);
    let issue = w.issue_of("t-3");
    w.tracker.add_comment_as(&issue, "Looks right", "kim");
    w.tracker.calls.borrow_mut().clear();
    let s = w.pass(false);
    assert_eq!((s.comments_pulled, s.errors.len()), (1, 0), "{s:?}");
    assert_eq!(w.board.tasks["t-3"].comments[0].text, "Looks right");
    let count = |name: &str| {
        let calls = w.tracker.calls.borrow();
        calls.iter().filter(|c| *c == name).count()
    };
    assert_eq!((count("comments_since"), count("comments")), (1, 0));
    assert_eq!(w.pass(false).comments_pulled, 0, "once only");
    // A comment an import brought over is not copied a second time.
    w.tracker.add_comment_as(&issue, "Shipped", "kim");
    let task = w.board.tasks.get_mut("t-3").unwrap();
    task.comments.push(LocalComment {
        key: "t-3/7".into(),
        text: "Shipped".into(),
        author: Some("kim".into()),
        external: Some(format!("linear-comment:c-{issue}-2")),
    });
    assert_eq!(w.pass(false).comments_pulled, 0);
}

#[test]
fn a_task_derived_from_a_pull_request_is_never_sent() {
    let mut w = World::linked(Provider::Github);
    w.task("t-pr", "Review PR #4");
    w.board
        .tasks
        .get_mut("t-pr")
        .unwrap()
        .fields
        .insert("derivedFrom".into(), Value::from("github-pr:4"));
    assert_eq!(w.pass(false).created_remote, 0);
}

#[test]
fn a_malformed_issue_id_on_a_task_is_never_requested() {
    let mut w = World::linked(Provider::Github);
    w.task("t-bad", "Odd");
    w.board
        .tasks
        .get_mut("t-bad")
        .unwrap()
        .fields
        .insert("external".into(), Value::from("github:1/../../user"));
    w.board_later();
    w.board.edit("t-bad", "title", json!("Odder"));
    w.pass(false);
    assert!(
        !w.tracker
            .calls
            .borrow()
            .iter()
            .any(|c| c == "get" || c == "comments")
    );
}

/// A team with more states than the board has statuses, and an issue in
/// each; no status is mapped by name.
fn wide_team() -> (World, Vec<(String, &'static str)>) {
    let mut w = World::new(Provider::Linear);
    w.mapping.statuses.clear();
    w.mapping.states.clear();
    w.mapping.state_types = [
        ("Backlog", "backlog"),
        ("Meeting", "unstarted"),
        ("Todo", "unstarted"),
        ("In Progress", "started"),
        ("In Review", "started"),
        ("Blocked", "started"),
        ("Canceled", "canceled"),
        ("Duplicate", "canceled"),
    ]
    .iter()
    .map(|(name, kind)| State {
        name: (*name).into(),
        kind: (*kind).into(),
    })
    .collect();
    w.tracker_later();
    let issues = ["Meeting", "In Review", "Blocked", "Duplicate"]
        .map(|state| {
            let values = json!({
                "title": state, "body": "", "status": state, "priority": 2,
                "labels": [], "assignee": null
            });
            let id = w.tracker.open(serde_json::from_value(values).unwrap());
            (id, state)
        })
        .to_vec();
    (w, issues)
}

fn untouched(w: &World, issues: &[(String, &'static str)], when: &str) {
    for (id, state) in issues {
        assert_eq!(w.tracker.value(id, "status"), *state, "{when}");
    }
}

#[test]
fn an_import_after_a_reconnect_sends_no_status() {
    let (mut w, issues) = wide_team();
    assert_eq!(w.pass(true).pushed, 0);
    untouched(&w, &issues, "the first import");
    // A disconnect forgets what the sync knew; the tasks stay, and are
    // edited here before the next connection.
    w.state = SyncState::default();
    w.board_later();
    let ids: Vec<String> = w.board.tasks.keys().cloned().collect();
    for id in &ids {
        w.board.edit(id, "priority", json!("high"));
    }
    // One in review here, as a word import makes it.
    let review = ids
        .iter()
        .find(|id| w.board.value(id, "title") == "In Review")
        .unwrap();
    w.board.edit(review, "status", json!("review"));
    let s = w.pass(true);
    assert_eq!((s.pushed, s.conflicts.len()), (0, 0), "{s:?}");
    untouched(&w, &issues, "an import after a reconnect");
    assert_eq!(w.board.value(review, "status"), "review");
    w.board_later();
    for id in &ids {
        w.board.edit(id, "title", json!("Renamed"));
    }
    assert_eq!(w.pass(false).pushed, 4, "an edit here still crosses");
    untouched(&w, &issues, "an edit of another field");
}

#[test]
fn naming_statuses_later_sends_no_status_the_team_already_says() {
    let (mut w, issues) = wide_team();
    w.pass(true);
    w.mapping.statuses = [("ready", "Todo"), ("working", "In Progress")]
        .map(|(l, r)| (l.to_owned(), r.to_owned()))
        .into();
    assert_eq!(w.pass(false).pushed, 0);
    untouched(&w, &issues, "the statuses were named");
}

#[test]
fn a_status_changed_here_still_goes_to_a_team_with_more_states() {
    let (mut w, issues) = wide_team();
    w.pass(true);
    w.board_later();
    let task = w
        .board
        .tasks
        .iter()
        .find(|(_, t)| t.fields["title"] == "Blocked")
        .map(|(id, _)| id.clone())
        .unwrap();
    w.board.edit(&task, "status", json!("dropped"));
    assert_eq!(w.pass(false).pushed, 1);
    let blocked = &issues.iter().find(|(_, s)| *s == "Blocked").unwrap().0;
    assert_eq!(w.tracker.value(blocked, "status"), "Canceled");
}

#[test]
fn a_status_of_the_same_name_goes_to_that_state_not_the_first_of_its_type() {
    // The board has the team's own words, as an import gives it, and the
    // connection was made without listing them.
    let (mut w, issues) = wide_team();
    w.model.statuses = w
        .mapping
        .state_types
        .iter()
        .map(|s| home::model::Status {
            name: s.name.clone(),
            kind: s.kind.clone(),
        })
        .collect();
    w.pass(true);
    let task = w
        .board
        .tasks
        .iter()
        .find(|(_, t)| t.fields["title"] == "Blocked")
        .map(|(id, _)| id.clone())
        .unwrap();
    let blocked = &issues.iter().find(|(_, s)| *s == "Blocked").unwrap().0;
    for state in [
        "In Review",
        "In Progress",
        "Blocked",
        "Duplicate",
        "Canceled",
    ] {
        w.board_later();
        w.board.edit(&task, "status", json!(state));
        assert_eq!(w.pass(false).pushed, 1, "{state}");
        assert_eq!(w.tracker.value(blocked, "status"), state);
    }
}
