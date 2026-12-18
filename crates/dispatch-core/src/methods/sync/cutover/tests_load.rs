//! A big import against a generated team: a page of steps per
//! transaction, a handful of events whatever its size, a status that says
//! how far it is, and a cancel that stops it. No test reaches Linear.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use integrate::linear::export::{Attachment, Comment, Export, Issue};
use integrate::linear::plan;
use integrate::tracker::Provider;
use kernel::methods::{Caller, Ctx, Transport};
use kernel::rpc::ErrorKind;
use serde_json::json;

use super::apply::{PAGE, saved};
use super::have;
use super::team::{Team, recorded};
use super::tests::Core;
use crate::methods::sync::importing::{Phase, Progress, readable};
use crate::methods::sync::run::Remote;
use crate::methods::sync::store::{self, Linked};
use crate::methods::task::board::Board;

/// The recorded team with `n` issues of its first one's shape, each with
/// a link and two comments.
fn many(n: usize) -> Export {
    let mut e = recorded();
    let shape = e.issues[0].clone();
    e.issues = (0..n)
        .map(|i| Issue {
            id: format!("x-{i}"),
            identifier: format!("DIS-{}", 100 + i),
            number: 100 + i as u64,
            url: format!("https://linear.app/acme/issue/DIS-{}", 100 + i),
            title: format!("Issue {i}"),
            relations: vec![],
            attachments: vec![Attachment {
                title: "a".into(),
                url: format!("https://x.example/{i}"),
            }],
            comments: (0..2)
                .map(|c| Comment {
                    id: format!("c-{i}-{c}"),
                    body: "words".into(),
                    user: Some("u-ada".into()),
                    created_at: "2026-11-02T10:00:00.000Z".into(),
                    ..Comment::default()
                })
                .collect(),
            parent: None,
            project: None,
            ..shape.clone()
        })
        .collect();
    e.documents.clear();
    e
}

fn connected(core: &Core) -> Linked {
    core.call("sync.take", json!({ "project": "dis" }));
    core.call(
        "integrate.connect",
        json!({
            "project": "dis", "provider": "linear", "token": "test-token",
            "team": "6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a",
        }),
    );
    let project = Board::project(&core.ctx(), "dis").unwrap();
    core.kernel
        .read(|c| store::one(c, &project.id, Provider::Linear))
        .unwrap()
        .unwrap()
}

#[test]
fn a_big_import_writes_a_page_per_transaction_and_tells_subscribers_once() {
    let core = Core::new();
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "dis").unwrap();
    let export = many(300);
    let planned = plan::plan(
        &export,
        &have(
            &board,
            &ctx,
            &project,
            std::collections::BTreeSet::default(),
        )
        .unwrap(),
    );
    let pages = planned.steps.len().div_ceil(PAGE);
    assert!(pages > 10, "{} steps", planned.steps.len());

    let mut heard = core.kernel.listen();
    let before = core.kernel.commits();
    let applied = saved(&board, &ctx, &project, &planned, None);
    assert_eq!(applied.errors, Vec::<String>::new());
    assert_eq!(applied.done, planned.steps.len());
    assert_eq!(
        core.kernel.commits() - before,
        pages as u64 + 1,
        "one transaction per page, and the reset"
    );
    let kinds: Vec<String> = std::iter::from_fn(|| heard.try_recv().ok())
        .map(|e| e.kind.clone())
        .collect();
    assert_eq!(kinds, ["board.reset"], "not one event per change");
    let issues = core
        .tasks()
        .iter()
        .filter(|t| t["id"].as_str().is_some_and(|id| id.starts_with("lin-x-")))
        .count();
    assert_eq!(issues, 300, "every issue is on the board");
}

#[test]
fn a_whole_import_says_its_progress_in_a_bounded_number_of_events() {
    let core = Core::new();
    let mut linked = connected(&core);
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "dis").unwrap();
    let team = Team::of(many(300));
    let remote = Remote {
        tracker: &team,
        workspace: Some(&team),
        person: None,
    };
    let mut heard = core.kernel.listen();
    let started = Instant::now();
    let imported =
        super::followed(&board, &ctx, &project, &mut linked, remote, &team, |_| {}).unwrap();
    let took = started.elapsed().as_secs();
    assert_eq!(imported.applied.errors, Vec::<String>::new());
    assert_eq!(imported.remaining, 0);
    let heard: Vec<_> = std::iter::from_fn(|| heard.try_recv().ok()).collect();
    let progress = heard
        .iter()
        .filter(|e| e.kind == "linear.import.progress")
        .count();
    assert!(
        progress as u64 <= 2 * took + 3,
        "{progress} progress events in {took}s"
    );
    let board_events = heard
        .iter()
        .filter(|e| e.kind.starts_with("task.") || e.kind == "collection.changed")
        .count();
    assert_eq!(board_events, 0, "the board's own events stay quiet");
    assert!(heard.len() < 20, "{} events", heard.len());
    let last = heard
        .iter()
        .rfind(|e| e.kind == "linear.import.progress")
        .expect("the end is said");
    assert_eq!(last.data["phase"], "done", "the last event is the end");
    let status = &board.homes.imports().status(Some(&project.id))[0];
    assert_eq!(status.phase, Phase::Done, "{status:?}");
    assert_eq!((status.done, status.total), (300, Some(300)));
}

#[test]
fn a_cancel_stops_the_import_between_pages_and_the_status_counted_it() {
    let core = Core::new();
    let linked = connected(&core);
    let (ctx, board) = (core.ctx(), core.board());
    let project = Board::project(&ctx, "dis").unwrap();
    let imports = board.homes.imports().clone();
    let id = project.id.clone();
    let mut seen: Option<Progress> = None;
    let imported = std::thread::scope(|s| {
        let running = s.spawn(|| {
            let mut linked = linked;
            let team = Team::of(many(600));
            let remote = Remote {
                tracker: &team,
                workspace: Some(&team),
                person: None,
            };
            super::followed(&board, &ctx, &project, &mut linked, remote, &team, |_| {})
        });
        let until = Instant::now() + Duration::from_secs(60);
        while Instant::now() < until && !running.is_finished() {
            let now = imports.status(Some(&id)).pop();
            if let Some(p) = now.filter(|p| p.phase == Phase::Saving && p.done > 0) {
                seen = Some(p);
                core.call("linear.import.cancel", json!({ "project": "dis" }));
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        running.join().unwrap().unwrap()
    });
    let seen = seen.expect("the import was seen saving");
    let total = seen.total.expect("saving knows its total");
    assert!(seen.done < total, "{seen:?}");
    assert!(imported.cancelled, "{:?}", imported.applied);
    assert!(imported.remaining > 0);
    let status = core.call("linear.import.status", json!({ "project": "dis" }));
    let status = &status["imports"][0];
    assert_eq!(status["phase"], "cancelled", "{status}");
    assert_eq!(status["total"], total);
    assert!(status["done"].as_u64().unwrap() < total);
    let on_board = core
        .tasks()
        .iter()
        .filter(|t| t["id"].as_str().is_some_and(|id| id.starts_with("lin-x-")))
        .count();
    assert!((1..600).contains(&on_board), "{on_board} tasks");
    assert_eq!(
        core.call("linear.import.cancel", json!({ "project": "dis" }))["cancelled"],
        false,
        "nothing left to cancel"
    );
}

#[test]
fn the_status_lists_only_the_imports_of_projects_the_caller_reads() {
    let core = Core::new();
    let other = tempfile::tempdir().unwrap();
    core.call(
        "project.add",
        json!({ "path": other.path(), "name": "other" }),
    );
    let ctx = core.ctx();
    let (dis, elsewhere) = (
        Board::project(&ctx, "dis").unwrap(),
        Board::project(&ctx, "other").unwrap(),
    );
    let imports = core.board().homes.imports().clone();
    let _tickets = [
        imports.start(&dis.id, 1).unwrap(),
        imports.start(&elsewhere.id, 1).unwrap(),
    ];
    let projects = |caller: &Ctx<'_>, named: Option<&str>| {
        readable(caller, &imports, named)
            .map(|all| all.into_iter().map(|p| p.project).collect::<BTreeSet<_>>())
    };
    let both = BTreeSet::from([dis.id.clone(), elsewhere.id.clone()]);
    assert_eq!(
        projects(&ctx, None).unwrap(),
        both,
        "the operator reads both"
    );
    let joined = core.call(
        "session.join",
        json!({ "client": "claude-code", "key": "k-1", "cwd": dis.path }),
    );
    let n: i64 = core
        .kernel
        .read(|c| {
            Ok(c.query_row(
                "SELECT n FROM sessions WHERE id = ?1",
                [joined["session"]["id"].as_str().unwrap()],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    let session = Ctx {
        caller: Caller::session(Transport::InProcess, n),
        kernel: &core.kernel,
        stream: None,
    };
    assert_eq!(
        projects(&session, None).unwrap(),
        BTreeSet::from([dis.id.clone()]),
        "a session sees its own project's import only"
    );
    let refused = projects(&session, Some("other")).unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Forbidden, "{}", refused.message);
}
