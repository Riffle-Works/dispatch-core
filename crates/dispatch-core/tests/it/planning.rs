//! Planning through the CLI, on a seeded board: each `planning.*` method's
//! answer, applying the allocation, and who may call what.

use std::path::Path;

use serde_json::{Value, json};

use crate::common::Session;

const TODAY: &str = "2026-10-26";

fn in_folder(session: &Session, folder: &Path, args: &[&str]) -> Value {
    let mut args = args.to_vec();
    args.push("--json");
    let out = session
        .command()
        .current_dir(folder)
        .args(&args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Project Orion (lead `human:lead`, capacity 4), its next milestone `m`
/// due in five days with tasks `a` ← `b` ← `c` chained by `blockedBy`, and a
/// later milestone `m2` with no "Done means".
fn seed(session: &Session) -> tempfile::TempDir {
    let folder = tempfile::Builder::new().prefix("plan-").tempdir().unwrap();
    let f = folder.path();
    std::fs::create_dir(f.join(".dispatch")).unwrap();
    std::fs::write(
        f.join(".dispatch/config.yml"),
        "planning:\n  capacity: { \"human:lead\": 4 }\n  watchers: [\"human:boss\"]\n",
    )
    .unwrap();
    session.run_json(&["project", "add", f.to_str().unwrap(), "--name", "orion"]);
    let create = |id: &str, title: &str, fields: Value| {
        let fields = fields.to_string();
        in_folder(
            session,
            f,
            &["task", "create", title, "--id", id, "--fields", &fields],
        );
    };
    create(
        "p",
        "Orion",
        json!({ "kind": "project", "status": "working", "assignee": "human:lead" }),
    );
    create(
        "m",
        "Beta",
        json!({ "kind": "milestone", "parent": "p", "dueDate": "2026-10-31",
                "body": "Done means: shipped" }),
    );
    create(
        "m2",
        "Later",
        json!({ "kind": "milestone", "parent": "p", "dueDate": "2026-12-01" }),
    );
    create(
        "a",
        "First",
        json!({ "parent": "m", "estimate": 3, "priority": "high" }),
    );
    create(
        "b",
        "Second",
        json!({ "parent": "m", "estimate": 2, "status": "ready", "blockedBy": ["a"] }),
    );
    create(
        "c",
        "Third",
        json!({ "parent": "m", "status": "ready", "blockedBy": ["b"] }),
    );
    create("d", "After", json!({ "parent": "m2", "estimate": 1 }));
    folder
}

fn ids(list: &Value, key: &str) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|x| x[key].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn every_planning_read_answers_on_a_seeded_board() {
    let session = Session::new();
    let folder = seed(&session);
    let f = folder.path();
    let read = |args: &[&str]| {
        let mut all = vec!["planning"];
        all.extend_from_slice(args);
        in_folder(&session, f, &all)
    };

    let settings = read(&["settings"]);
    assert_eq!(settings["settings"]["capacity"]["human:lead"], 4.0);
    assert_eq!(settings["settings"]["warnLeadDays"], 7);
    assert_eq!(settings["estimateOptions"].as_array().unwrap().len(), 5);

    let progress = read(&["progress", "m", "--today", TODAY]);
    let m = &progress["containers"][0]["assessment"];
    assert_eq!(m["progress"]["open"], 3);
    assert_eq!(m["progress"]["points"]["scope"], 5.0);
    assert_eq!(m["progress"]["points"]["unestimated"], 1);
    assert_eq!(m["daysLeft"], 5);
    assert_eq!(m["isNext"], true);
    let all = read(&["progress", "--today", TODAY]);
    assert_eq!(ids(&all["containers"], "id"), ["p", "m", "m2"]);

    let rubric = read(&["rubric", "--today", TODAY]);
    assert_eq!(rubric["milestones"][0]["rubric"]["valid"], true);
    assert_eq!(rubric["milestones"][1]["id"], "m2");
    assert_eq!(
        rubric["milestones"][1]["rubric"]["gaps"],
        json!(["no_done_means"])
    );

    // The plan gives the lead m's three tasks; the second goes past capacity.
    let alloc = read(&["allocation", "--today", TODAY]);
    let actions = &alloc["projects"][0]["actions"];
    assert_eq!(ids(actions, "task"), ["a", "b", "c"]);
    assert_eq!(actions[0]["toStatus"], "ready", "backlog moves to ready");
    let over: Vec<bool> = actions
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["overCapacity"].as_bool().unwrap())
        .collect();
    assert_eq!(over, [false, true, true]);
    let lead = &alloc["people"][0];
    assert_eq!(
        (lead["person"].as_str(), lead["planned"].as_f64()),
        (Some("human:lead"), Some(5.0))
    );

    // m is at risk: everything open is unassigned and the pace is behind.
    let digest = read(&["digest", "--today", TODAY]);
    let notice = &digest["notices"][0];
    assert_eq!(notice["kind"], "at_risk");
    assert_eq!(notice["subject"], "m");
    assert_eq!(notice["recipients"], json!(["human:lead", "human:boss"]));
    assert_eq!(digest["changed"]["created"].as_array().unwrap().len(), 7);
    let boss = read(&["digest", "--today", TODAY, "--person", "human:boss"]);
    assert_eq!(boss["notices"].as_array().unwrap().len(), 1);
    let nobody = read(&["digest", "--today", TODAY, "--person", "human:nobody"]);
    assert_eq!(nobody["notices"], json!([]));

    let audit = read(&["audit", "--today", TODAY]);
    let kinds = ids(&audit["warnings"], "kind");
    assert!(kinds.contains(&"blocked_chain".to_owned()), "{kinds:?}");
    assert!(kinds.contains(&"missing_estimate".to_owned()), "{kinds:?}");
    assert!(
        !kinds.contains(&"invalid_milestone".to_owned()),
        "m2 is not next, so its gap blocks nothing"
    );
    let chains = read(&["audit", "--today", TODAY, "--kind", "blocked_chain"]);
    assert_eq!(chains["warnings"][0]["subject"], "a");
    assert_eq!(chains["warnings"][0]["tasks"], json!(["b", "c"]));
    assert_eq!(chains["counts"], json!({ "blocked_chain": 1 }));

    let graph = read(&["graph", "m"]);
    assert_eq!(graph["layers"], json!([["a"], ["b"], ["c"]]));
    assert_eq!(graph["cycles"], json!([]));

    let tl = read(&["timeline", "--today", TODAY]);
    let lane = &tl["groups"][0]["lanes"][0];
    assert_eq!(lane["project"], "p");
    assert_eq!(ids(&lane["bars"], "milestone"), ["m", "m2"]);
    assert_eq!(lane["bars"][1]["start"], "2026-10-31");
    assert_eq!(tl["windowStart"], "2026-10-12");

    // A bad day is refused, and naming no day plans for today.
    let out = session
        .command()
        .current_dir(f)
        .args(["planning", "digest", "--today", "soon"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(64));
    assert!(read(&["digest"])["today"].is_string());

    // A threshold out of range is refused by name, never a crash.
    std::fs::write(
        f.join(".dispatch/config.yml"),
        "planning:\n  timelineDaysAhead: 9223372036854775807\n",
    )
    .unwrap();
    let out = session
        .command()
        .current_dir(f)
        .args(["planning", "timeline"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(64));
    assert!(String::from_utf8_lossy(&out.stderr).contains("timelineDaysAhead"));
}

#[test]
fn applying_the_allocation_assigns_comments_logs_and_is_idempotent() {
    let session = Session::new();
    let folder = seed(&session);
    let f = folder.path();

    let run = in_folder(&session, f, &["planning", "allocate", "--today", TODAY]);
    assert_eq!(
        (run["assigned"].as_u64(), run["failed"].as_u64()),
        (Some(3), Some(0))
    );
    assert_eq!(run["trigger"], "manual");
    let a = in_folder(&session, f, &["task", "get", "a"]);
    assert_eq!(a["fields"]["assignee"], "human:lead");
    assert_eq!(a["fields"]["status"], "ready");
    let said = a["records"][0]["entry"].as_str().unwrap();
    assert!(
        said.starts_with("Assigned by the allocation: you lead Orion"),
        "{said}"
    );
    assert!(said.contains("milestone Beta, due Oct 31, 2026"), "{said}");

    let again = in_folder(&session, f, &["planning", "allocate", "--today", TODAY]);
    assert_eq!(again["assigned"], 0, "planning again finds nothing to do");
    let runs = in_folder(&session, f, &["planning", "runs"]);
    assert_eq!(runs["runs"].as_array().unwrap().len(), 2);
    assert_eq!(runs["runs"][1]["items"].as_array().unwrap().len(), 3);

    // The lead's week shows the three as new, due this week, past capacity.
    let week = in_folder(
        &session,
        f,
        &["planning", "week", "human:lead", "--today", TODAY],
    );
    assert_eq!(week["sections"][0]["milestone"], "m");
    assert_eq!(week["sections"][0]["thisWeek"], true);
    assert_eq!(week["totals"]["new"], 3);
    assert_eq!(week["capacity"], 4.0);
    let audit = in_folder(
        &session,
        f,
        &[
            "planning",
            "audit",
            "--today",
            TODAY,
            "--kind",
            "over_allocated",
        ],
    );
    assert_eq!(audit["warnings"][0]["subject"], "human:lead");
}

#[test]
fn a_session_reads_its_projects_plan_but_only_the_operator_applies_it() {
    let session = Session::new();
    let _core = session.start_foreground();
    let folder = seed(&session);
    let (terminal, token) = session.token_terminal_in(Some(folder.path()));
    let path = folder.path().to_str().unwrap();
    for method in ["digest", "audit", "allocation", "week", "graph", "timeline"] {
        let out = session.run_as(&token, &["planning", method, "--project", path, "--json"]);
        assert!(
            out.status.success(),
            "{method}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = session.run_as(&token, &["planning", "allocate", "--project", path]);
    assert_eq!(out.status.code(), Some(77), "the operator's");
    session.run_json(&["terminal", "kill", &terminal]);
}
