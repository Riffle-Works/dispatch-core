use super::*;
use crate::fake::{FakeBoard, FakeTracker};
use crate::tracker::Provider;

const TEAM: &str = "team-1";
const NOW: i64 = 1_793_016_000_000;

fn initiative(id: &str, projects: &[&str]) -> Initiative {
    Initiative {
        id: id.into(),
        name: id.to_uppercase(),
        projects: projects.iter().map(|p| (*p).to_owned()).collect(),
        ..Initiative::default()
    }
}

fn under(parent: &str, mut i: Initiative) -> Initiative {
    i.parent = Some(parent.into());
    i
}

fn led_by(team: &str, mut i: Initiative) -> Initiative {
    i.lead_team = Some(team.into());
    i
}

/// A board with Linear's project `p-1` on it, as task `launch`.
fn board() -> FakeBoard {
    let mut board = FakeBoard::new(NOW);
    let project = json!({ "kind": "project", "title": "Launch", "external": "linear-project:p-1" });
    board.add(
        "launch",
        project.as_object().unwrap().clone().into_iter().collect(),
    );
    board
}

fn linear(all: &[Initiative]) -> FakeTracker {
    let linear = FakeTracker::new(Provider::Linear, NOW);
    *linear.initiatives.borrow_mut() = all.to_vec();
    linear
}

struct Look<'a> {
    board: &'a mut FakeBoard,
    linear: &'a FakeTracker,
    state: &'a mut SyncState,
}

impl Look<'_> {
    fn at(&mut self, now_ms: i64, import: bool) -> ContainerSummary {
        let mut s = ContainerSummary::default();
        Initiatives {
            local: &mut *self.board,
            workspace: self.linear,
            state: &mut *self.state,
            team: TEAM,
            now_ms,
        }
        .run(import, &mut s);
        s
    }
}

fn find(board: &FakeBoard, title: &str) -> String {
    board
        .tasks
        .values()
        .find(|t| text(t, "title") == Some(title))
        .unwrap_or_else(|| panic!("no {title}"))
        .id
        .clone()
}

#[test]
fn the_teams_initiatives_and_nobodys_are_ours_and_other_teams_are_not() {
    let all = [
        initiative("holds-ours", &["p-9", "p-1"]),
        initiative("theirs", &["p-9"]),
        initiative("empty", &[]),
        led_by(TEAM, initiative("we-lead", &[])),
        led_by("team-2", initiative("they-lead", &[])),
        // Ours only through a sub-initiative.
        initiative("top", &[]),
        under("top", initiative("sub", &["p-1"])),
        under("top", initiative("sub-empty", &[])),
        // Under another team's.
        under("theirs", initiative("theirs-empty", &[])),
        // A loop ends.
        under("loop-b", initiative("loop-a", &[])),
        under("loop-a", initiative("loop-b", &[])),
    ];
    let kept = ours(&all, &BTreeSet::from(["p-1"]), TEAM);
    let want = [
        "empty",
        "holds-ours",
        "loop-a",
        "loop-b",
        "sub",
        "sub-empty",
        "top",
        "we-lead",
    ];
    assert_eq!(kept, want.map(String::from).into());
}

#[test]
fn a_sync_brings_an_initiative_made_after_the_import_with_its_project() {
    let (mut board, mut state) = (board(), SyncState::default());
    let mut goal = initiative("goal", &["p-1", "p-9"]);
    goal.status = Some("Active".into());
    goal.target_date = Some("2027-03-31".into());
    goal.description = Some("Why.".into());
    let linear = linear(&[
        initiative("top", &[]),
        under("top", goal),
        initiative("theirs", &["p-9"]),
    ]);
    let s = Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW, false);
    assert_eq!((s.created_local, s.errors.len()), (2, 0), "{s:?}");
    let goal = find(&board, "GOAL");
    assert_eq!(board.value(&goal, "kind"), "initiative");
    assert_eq!(board.value(&goal, "external"), "linear-initiative:goal");
    assert_eq!(board.value(&goal, "containerStatus"), "active");
    assert_eq!(board.value(&goal, "dueDate"), "2027-03-31");
    assert_eq!(board.value(&goal, "body"), "Why.");
    assert_eq!(board.value(&goal, "parent"), json!(find(&board, "TOP")));
    assert_eq!(board.value("launch", "initiatives"), json!([goal]));

    // Again, nothing changes; and it is not read again before it is due.
    let before = board.tasks.clone();
    let s = Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW + EVERY_MS, false);
    assert_eq!(s, ContainerSummary::default());
    assert_eq!(board.tasks, before);
    let reads = linear.calls.borrow().len();
    Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW + EVERY_MS + 1, false);
    assert_eq!(linear.calls.borrow().len(), reads);
}

#[test]
fn what_changed_in_linear_comes_over_and_what_changed_here_stays() {
    let (mut board, mut state) = (board(), SyncState::default());
    let linear = linear(&[initiative("a", &["p-1"]), initiative("b", &[])]);
    Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW, false);
    let (a, b) = (find(&board, "A"), find(&board, "B"));
    board.edit(&a, "body", json!("My notes"));
    {
        let mut all = linear.initiatives.borrow_mut();
        all[0].name = "Renamed".into();
        all[0].projects.clear();
        all[1].projects = vec!["p-1".into()];
        all[1].status = Some("Completed".into());
    }
    let s = Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW + EVERY_MS, false);
    assert_eq!(s.pulled, 2, "{s:?}");
    assert_eq!(board.value(&a, "title"), "Renamed");
    assert_eq!(board.value(&a, "body"), "My notes");
    assert_eq!(board.value(&b, "containerStatus"), "completed");
    assert_eq!(board.value("launch", "initiatives"), json!([b]), "it moved");

    // Taken out of it here: Linear not having changed, it stays out.
    board.edit("launch", "initiatives", json!([]));
    Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW + 2 * EVERY_MS, false);
    assert_eq!(board.value("launch", "initiatives"), json!([]));
}

#[test]
fn one_removed_here_comes_back_only_with_an_import() {
    let (mut board, mut state) = (board(), SyncState::default());
    let linear = linear(&[initiative("a", &["p-1"])]);
    Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW, false);
    let a = find(&board, "A");
    board.tasks.remove(&a);
    board.edit("launch", "initiatives", json!([]));
    let s = Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW + EVERY_MS, false);
    assert_eq!(s.created_local, 0);
    let s = Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW + EVERY_MS + 1, true);
    assert_eq!(s.created_local, 1, "{s:?}");
}

#[test]
fn a_board_with_none_of_the_teams_projects_waits_for_an_import() {
    let (mut board, mut state) = (FakeBoard::new(NOW), SyncState::default());
    let linear = linear(&[initiative("a", &[])]);
    Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW, false);
    assert!(board.tasks.is_empty(), "the first pass only links");
    assert!(linear.calls.borrow().is_empty());
    Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW, true);
    assert_eq!(board.tasks.len(), 1);
}

#[test]
fn a_failed_read_and_another_projects_link_are_heeded() {
    let (mut board, mut state) = (board(), SyncState::default());
    let linear = linear(&[initiative("a", &["p-1"])]);
    board
        .elsewhere
        .insert("linear-initiative:a".into(), "p-other".into());
    let s = Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW, true);
    assert_eq!(
        (s.created_local, board.tasks.len()),
        (0, 1),
        "another project here has it"
    );
    *linear.fail_next.borrow_mut() = Some(crate::tracker::TrackerError::new(
        crate::tracker::ErrorKind::Api,
        "Query too complex",
    ));
    let s = Look {
        board: &mut board,
        linear: &linear,
        state: &mut state,
    }
    .at(NOW + EVERY_MS, false);
    assert_eq!(s.errors.len(), 1);
    assert!(s.errors[0].starts_with("initiatives: "), "{s:?}");
    assert!(s.errors[0].contains("Query too complex"), "{s:?}");
}
