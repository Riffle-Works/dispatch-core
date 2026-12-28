//! What the workers look through every second: `store::unfinished` must
//! hold every run any of them would pick from all runs, or that run hangs
//! for good (a failed one never gives its task back).

use kernel::store::Store;
use runner::model::{Run, Usages};
use runner::store::{MIGRATIONS, Spec, briefs, insert, list, save, unfinished};
use runner::{asked, mailed, person, retry, stall};
use rusqlite::Connection;
use serde_json::{Value, json};

const NOW: i64 = 1_000_000;

const STATES: [&str; 15] = [
    "starting",
    "working",
    "fixing",
    "waiting",
    "checking",
    "browsing",
    "checks-failed",
    "reviewing",
    "ready",
    "pr-open",
    "landed",
    "closed",
    "failed",
    "interrupted",
    "stopped",
];

fn document(id: usize, state: &str) -> Value {
    json!({
        "id": format!("r-{id}"), "project": "p", "task": format!("t-{id}"), "agent": "claude",
        "adapter": "claude", "mode": "manual", "state": state, "phase": null, "round": 0,
        "session": null, "agentSession": null, "costUsd": 0.0, "turns": 0, "tokens": 0,
        "caps": { "maxUsd": null, "maxTurns": null }, "writes": [], "reason": null,
        "approvedTools": [], "landed": null, "pending": null,
        "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "0" },
        "usage": serde_json::to_value(Usages::default()).unwrap(), "model": null,
        "createdAtMs": 0, "updatedAtMs": id
    })
}

fn run(id: usize, state: &str) -> Run {
    serde_json::from_value(document(id, state)).unwrap()
}

/// The next number of a small repeatable generator, below `n`.
fn roll(seed: &mut u64, n: usize) -> usize {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    usize::try_from(*seed % u64::try_from(n).unwrap()).unwrap()
}

/// A run in any mix of state, pending action, failure and pull request,
/// mixes the pipeline never makes included.
fn random_run(seed: &mut u64, id: usize) -> Run {
    let state = STATES[roll(seed, STATES.len())];
    let mut d = document(id, state);
    let actions = [
        json!({ "do": "release", "why": "\"pending\":null,\"state\":\"open\"" }),
        json!({ "do": "close" }),
        json!({ "do": "reopen" }),
        json!({ "do": "resume" }),
        json!({ "do": "something-old" }),
    ];
    if roll(seed, 3) == 0 {
        d["pending"] = actions[roll(seed, actions.len())].clone();
    }
    if roll(seed, 3) == 0 {
        d["failure"] = json!({ "kind": "usage-limit", "resetsAtMs": NOW });
        if roll(seed, 2) == 0 {
            d["failure"]["retryAtMs"] = json!(NOW - 5 + i64::try_from(roll(seed, 10)).unwrap());
        }
    }
    if roll(seed, 2) == 0 {
        let pr = ["open", "merged", "closed"][roll(seed, 3)];
        d["pr"] = json!({ "number": 1, "url": "u", "base": "main", "state": pr,
            "pushed": "a", "openedAtMs": 1 });
    }
    if roll(seed, 2) == 0 {
        d["session"] = json!("s-1");
    }
    d["adapter"] = json!(["claude", "codex", "one-shot"][roll(seed, 3)]);
    d["reason"] = json!(
        [
            None,
            Some("says \"pending\":{} and 'x'"),
            Some(stall::STALLED)
        ][roll(seed, 3)]
    );
    serde_json::from_value(d).unwrap()
}

type Picks = (&'static str, fn(&Run) -> bool);

/// Every worker's own rule for the runs it acts on.
const PICKS: [Picks; 7] = [
    ("the pipeline's next action", |r| r.pending.is_some()),
    ("an answered question", asked::waits),
    ("the person's words", person::between_turns),
    ("mail", mailed::wakes),
    ("an agent that never started", |r| {
        stall::stalled(r, NOW, std::time::Duration::from_millis(5))
    }),
    ("usage that reset", |r| retry::reset(r, NOW)),
    ("an open pull request", Run::is_watched),
];

fn ids(runs: &[Run], pick: impl Fn(&Run) -> bool) -> Vec<&str> {
    runs.iter()
        .filter(|r| pick(r))
        .map(|r| r.id.as_str())
        .collect()
}

fn check(conn: &Connection, when: &str) {
    let all = list(conn).unwrap();
    let left = unfinished(conn).unwrap();
    for (what, pick) in PICKS {
        assert_eq!(ids(&left, pick), ids(&all, pick), "{what}, {when}");
    }
    assert_eq!(
        ids(&left, |_| true),
        ids(&all, Run::is_unfinished),
        "the column says what `is_unfinished` says, {when}"
    );
    let brief = briefs(conn).unwrap();
    assert_eq!(brief.len(), all.len());
    for (b, r) in brief.iter().zip(&all) {
        assert_eq!(
            (&b.id, &b.project, &b.task, b.updated_at_ms),
            (&r.id, &r.project, &r.task, r.updated_at_ms),
        );
        assert_eq!(b.unfinished, r.is_unfinished(), "{when}");
        assert_eq!(b.pr_open, r.pr.as_ref().is_some_and(|p| p.state == "open"));
    }
}

#[test]
fn a_run_that_is_over_is_left_out_only_once_nothing_is_pending() {
    let store = Store::open_in_memory(MIGRATIONS).unwrap();
    let conn = store.conn();
    let cases = [
        (
            "failed",
            json!({ "do": "release", "why": "the agent failed" }),
        ),
        ("stopped", json!({ "do": "release", "why": "stopped" })),
        ("landed", json!({ "do": "close" })),
        ("closed", json!({ "do": "reopen" })),
    ];
    for (i, (state, action)) in cases.into_iter().enumerate() {
        let mut r = run(i, state);
        r.pending = Some(serde_json::from_value(action).unwrap());
        insert(conn, &r, &Spec::default()).unwrap();
        assert_eq!(
            ids(&unfinished(conn).unwrap(), |_| true),
            [r.id.as_str()],
            "{state}"
        );
        r.pending = None;
        save(conn, &r).unwrap();
        assert_eq!(unfinished(conn).unwrap(), [], "{state}");
    }
}

#[test]
fn a_failed_run_tried_again_at_reset_is_kept_until_it_is() {
    let store = Store::open_in_memory(MIGRATIONS).unwrap();
    let conn = store.conn();
    let mut r = run(1, "failed");
    r.failure =
        serde_json::from_value(json!({ "kind": "usage-limit", "retryAtMs": NOW + 9 })).unwrap();
    insert(conn, &r, &Spec::default()).unwrap();
    assert_eq!(unfinished(conn).unwrap().len(), 1, "before it is due too");
    r.failure.as_mut().unwrap().retry_at_ms = None;
    save(conn, &r).unwrap();
    assert_eq!(unfinished(conn).unwrap(), []);
}

#[test]
fn every_worker_picks_the_same_runs_as_from_all_of_them() {
    for start in 1..=4_u64 {
        let store = Store::open_in_memory(MIGRATIONS).unwrap();
        let conn = store.conn();
        let mut seed = start.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        for n in 0..80 {
            insert(conn, &random_run(&mut seed, n), &Spec::default()).unwrap();
            for _ in 0..roll(&mut seed, 3) {
                let id = roll(&mut seed, n + 1);
                save(conn, &random_run(&mut seed, id)).unwrap();
            }
            check(conn, &format!("history {start}, run {n}"));
        }
    }
}

#[test]
fn runs_stored_by_an_older_core_are_sorted_as_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("machine.db");
    let old = Store::open(&path, &MIGRATIONS[..1]).unwrap();
    let mut seed = 77;
    for n in 0..200 {
        insert(old.conn(), &random_run(&mut seed, n), &Spec::default()).unwrap();
    }
    // Words older cores wrote for a state, and a document cut short.
    for (n, state) in ["verifying", "queued", "merging"].into_iter().enumerate() {
        old.conn()
            .execute(
                "INSERT INTO runs (id, state, data, spec) VALUES (?1, ?2, ?3, '{}')",
                (
                    format!("r-{}", 200 + n),
                    state,
                    document(200 + n, state).to_string(),
                ),
            )
            .unwrap();
    }
    drop(old);
    let new = Store::open(&path, MIGRATIONS).unwrap();
    check(new.conn(), "after the migration");

    let cut = Store::open(&dir.path().join("cut.db"), &MIGRATIONS[..1]).unwrap();
    cut.conn()
        .execute(
            "INSERT INTO runs (id, state, data, spec) VALUES ('r', 'landed', '{\"id', '')",
            [],
        )
        .unwrap();
    drop(cut);
    let cut = Store::open(&dir.path().join("cut.db"), MIGRATIONS);
    assert!(
        cut.is_ok(),
        "a broken document does not stop a core: {cut:?}"
    );
}

#[test]
fn an_idle_look_reads_no_finished_run() {
    let store = Store::open_in_memory(MIGRATIONS).unwrap();
    let explain = |sql: &str, column: usize| -> String {
        let mut stmt = store.conn().prepare(sql).unwrap();
        let rows = stmt
            .query_map([], |r| r.get::<_, Option<String>>(column))
            .unwrap();
        let rows: Vec<Option<String>> = rows.collect::<Result<_, _>>().unwrap();
        rows.into_iter().flatten().collect::<Vec<_>>().join("; ")
    };
    let left = "SELECT data FROM runs WHERE unfinished ORDER BY n";
    let plan = explain(&format!("EXPLAIN QUERY PLAN {left}"), 3);
    assert_eq!(plan, "SCAN runs USING INDEX runs_unfinished");
    let brief = "SELECT id, project, task, updated_at_ms, pr_open, unfinished
                 FROM runs INDEXED BY runs_brief ORDER BY n";
    let plan = explain(&format!("EXPLAIN QUERY PLAN {brief}"), 3);
    assert!(!plan.contains("TEMP B-TREE"), "{plan}");
    // Worked out from a document, a column would call this again.
    let calls = explain(&format!("EXPLAIN {brief}"), 5);
    assert!(!calls.contains("json_extract"), "{calls}");
}
