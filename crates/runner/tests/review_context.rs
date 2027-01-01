//! What the reviewer is given beyond the diff, and the gate: the prompt
//! carries the linked spec, past decisions, overlapping work and the
//! criteria that apply; findings cite their source; a critical finding
//! stops a run only under `review.gate: critical`.

use runner::config::RunnerConfig;
use runner::model::{Caps, Run, RunState, Usages};
use runner::pull::{verdict, wants_review};
use runner::review::{GATE_REASON, apply_criteria, gated, hold, holds, parse_output, prompt};
use runner::review_config::{Criterion, Gate, applying};
use runner::review_context::{Decision, Overlap, colliding, overlapping_runs};
use runner::review_prompt::ReviewInput;

fn criterion(name: &str, severity: &str, paths: &[&str]) -> Criterion {
    Criterion {
        name: name.into(),
        prompt: format!("Check {name}."),
        severity: severity.into(),
        paths: paths.iter().map(|p| (*p).to_owned()).collect(),
    }
}

#[test]
fn the_prompt_carries_the_spec_decisions_overlaps_and_applying_criteria() {
    let all = [
        criterion("migrations", "critical", &["migrations/**"]),
        criterion("screenshots", "minor", &["ui/**"]),
    ];
    let changed = vec!["migrations/001.sql".to_owned()];
    let criteria = applying(&all, &changed);
    let decisions = [Decision {
        source: "memory:#ABCD1234".into(),
        title: "Tokens are opaque".into(),
        text: "Never JWT.".into(),
    }];
    let overlaps = [Overlap {
        source: "run:r-2".into(),
        why: "run r-2 on task t-2 (live) writes migrations/001.sql".into(),
    }];
    let docs = "## Docs\nDocuments linked.\n\n~~~~ doc spec rev 1\n## Acceptance\n- Sessions expire.\n~~~~";
    let text = prompt(&ReviewInput {
        task_id: "t-1",
        title: "Sessions",
        body: "Do it.",
        diff: "+ CREATE TABLE",
        docs: Some(docs),
        decisions: &decisions,
        overlaps: &overlaps,
        criteria: &criteria,
        unread: &["memory: down".to_owned()],
        ..ReviewInput::default()
    });
    assert!(
        text.starts_with("# Adversarial review — t-1: Sessions"),
        "{text}"
    );
    for want in [
        "## Linked docs",
        "- Sessions expire.",
        "`spec:<doc>#<section heading>`",
        "## Past decisions",
        "### [memory:#ABCD1234] Tokens are opaque",
        "Never JWT.",
        "## Overlapping work\n",
        "- [run:r-2] run r-2 on task t-2 (live) writes migrations/001.sql",
        "### criterion `migrations` (critical)",
        "Check migrations.",
        "## Not read",
        "- memory: down",
        "\"source\":",
    ] {
        assert!(text.contains(want), "missing {want:?}:\n{text}");
    }
    assert!(
        !text.contains("screenshots"),
        "a criterion off its paths is left out"
    );
    // The sections come before the diff, the output rule last.
    let at = |s: &str| text.find(s).unwrap();
    assert!(at("## Linked docs") < at("## The diff") && at("## The diff") < at("## Output"));
}

#[test]
fn an_empty_context_adds_no_sections() {
    let text = prompt(&ReviewInput {
        task_id: "t-1",
        title: "x",
        body: "y",
        ..ReviewInput::default()
    });
    for absent in [
        "## Linked docs",
        "## Past decisions",
        "## Overlapping work",
        "review criteria",
        "## Not read",
    ] {
        assert!(!text.contains(absent), "{absent}:\n{text}");
    }
}

#[test]
fn findings_cite_their_source_and_a_criterion_sets_its_severity() {
    let mut findings = parse_output(
        r#"{"findings":[
            {"severity":"minor","title":"No down","detail":"d","source":"criterion:migrations","quote":"Has a down step."},
            {"severity":"important","title":"No expiry","detail":"d","source":"spec:s#acceptance","quote":"Sessions expire."},
            {"severity":"minor","title":"Plain","detail":"d"},
            {"severity":"minor","title":"Made up","detail":"d","source":"criterion:the secret plan"}
        ]}"#,
        "review:claude",
    )
    .unwrap();
    assert_eq!(findings[1].source.as_deref(), Some("spec:s#acceptance"));
    assert_eq!(findings[1].quote.as_deref(), Some("Sessions expire."));
    assert_eq!(findings[2].source, None);
    apply_criteria(&mut findings, &[criterion("migrations", "critical", &[])]);
    let severities: Vec<&str> = findings.iter().map(|f| f.severity.as_str()).collect();
    assert_eq!(severities, ["critical", "important", "minor", "minor"]);
    assert_eq!(findings[3].source, None, "no such criterion");
    let said = verdict("claude", Ok(&findings));
    assert!(
        said.contains("No down: d (criterion `migrations`)"),
        "{said}"
    );
    assert!(
        said.contains("No expiry: d (from the linked spec)"),
        "{said}"
    );
    // A pull request may be public: a doc's or memory's words stay out.
    assert!(!said.contains("Sessions expire."), "{said}");
    assert!(!said.contains("spec:s"), "{said}");
    assert!(!said.contains("secret plan"), "{said}");
}

#[test]
fn the_gate_stops_only_on_a_critical_finding_and_only_when_set() {
    let findings = parse_output(
        r#"{"findings":[
            {"severity":"critical","title":"No down","detail":"Cannot roll back.","source":"criterion:migrations"},
            {"severity":"important","title":"Slow","detail":"d"}
        ]}"#,
        "review",
    )
    .unwrap();
    assert_eq!(gated(Gate::Off, &findings), None, "off by default");
    let why = gated(Gate::Critical, &findings).unwrap();
    assert!(why.starts_with(GATE_REASON), "{why}");
    assert!(why.contains("(1 critical finding(s))"), "{why}");
    assert!(
        why.contains("- No down [criterion:migrations]: Cannot roll back."),
        "{why}"
    );
    assert!(!why.contains("Slow"), "{why}");
    assert_eq!(gated(Gate::Critical, &findings[1..]), None);
}

fn run(id: &str, task: &str, state: RunState, writes: &[&str]) -> Run {
    // A stored run's shape, filled in by serde's defaults where it has them.
    let usage = serde_json::to_value(Usages::default()).unwrap();
    let v = serde_json::json!({
        "id": id, "project": "p", "task": task, "agent": "claude", "adapter": "claude",
        "mode": "manual",
        "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "0" },
        "state": state, "phase": null, "round": 0, "session": null, "agentSession": null,
        "costUsd": 0.0, "turns": 0, "tokens": 0, "caps": Caps::default(), "writes": writes,
        "reason": null, "approvedTools": [], "landed": null, "pending": null,
        "usage": usage, "model": null, "createdAtMs": 0, "updatedAtMs": 0,
    });
    serde_json::from_value(v).unwrap()
}

#[test]
fn overlapping_runs_are_live_runs_of_the_project_writing_a_changed_path() {
    let me = run("r-1", "t-1", RunState::Reviewing, &[]);
    let others = [
        me.clone(),
        run("r-2", "t-2", RunState::Working, &["migrations/**"]),
        run("r-3", "t-3", RunState::Working, &["ui/**"]),
        run("r-4", "t-4", RunState::Landed, &["migrations/**"]),
    ];
    let got = overlapping_runs(&me, &["migrations/001.sql".to_owned()], &others);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].source, "run:r-2");
    assert!(got[0].why.contains("task t-2"), "{got:?}");
}

#[test]
fn collisions_are_cited_by_the_other_task_on_either_side() {
    let items = [
        serde_json::json!({ "task": "t-2", "title": "Routes", "claimedBy": "t-1",
                            "why": "declares a.rs, which APP-1 Sessions writes under its claim" }),
        serde_json::json!({ "task": "t-1", "title": "Sessions", "claimedBy": "t-3",
                            "why": "declares b.rs, which APP-3 Login writes under its claim" }),
        serde_json::json!({ "task": "t-4", "title": "Else", "claimedBy": "t-5", "why": "declares c" }),
    ];
    let got = colliding("t-1", &items);
    let sources: Vec<&str> = got.iter().map(|o| o.source.as_str()).collect();
    assert_eq!(sources, ["task:t-2", "task:t-3"]);
    assert!(got[0].why.contains("\"Routes\" declares a.rs"), "{got:?}");
}

fn config(review: &serde_json::Value) -> RunnerConfig {
    RunnerConfig::from_value(&serde_json::json!({ "review": review })).unwrap()
}

#[test]
fn criteria_or_a_gate_ask_for_a_review_unless_the_project_says_when() {
    let r = run("r-1", "t-1", RunState::Checking, &[]);
    let changed = ["a.rs".to_owned()];
    let criteria = serde_json::json!([{ "name": "a", "prompt": "p", "severity": "minor" }]);
    for (review, want) in [
        (serde_json::json!({ "criteria": criteria }), true),
        (serde_json::json!({ "gate": "critical" }), true),
        (
            serde_json::json!({ "criteria": criteria, "when": false }),
            false,
        ),
        (
            serde_json::json!({ "criteria": criteria, "paths": ["b/**"] }),
            false,
        ),
        (serde_json::json!({ "security": "off" }), false),
    ] {
        assert_eq!(
            wants_review(&config(&review), &r, &changed),
            want,
            "{review}"
        );
    }
}

#[test]
fn a_reviewed_run_is_reviewed_again_only_under_a_gate() {
    let mut r = run("r-1", "t-1", RunState::Checking, &[]);
    r.verdict = Some("clean".into());
    let off = config(&serde_json::json!({ "when": "always" }));
    let on = config(&serde_json::json!({ "when": "always", "gate": "critical" }));
    assert!(!wants_review(&off, &r, &[]));
    assert!(wants_review(&on, &r, &[]), "a new head is read too");
}

#[test]
fn the_gate_holds_only_the_commit_it_stopped_on() {
    let mut r = run("r-1", "t-1", RunState::PrOpen, &[]);
    assert!(!holds(Gate::Critical, &r, "abc"));
    r.gated_heads = vec!["abc".into()];
    assert!(holds(Gate::Critical, &r, "abc"));
    assert!(!holds(Gate::Critical, &r, "def"), "a fixed head merges");
    assert!(!holds(Gate::Off, &r, "abc"), "a gate turned off lets it go");
}

#[test]
fn a_held_commit_is_let_go_only_by_a_clean_review_of_it() {
    let mut held = Vec::new();
    hold(&mut held, "a", true, true);
    // Its fix is stopped too: the first, still on the pull request, stays.
    hold(&mut held, "b", true, true);
    assert_eq!(held, ["a", "b"]);
    hold(&mut held, "b", false, false);
    assert_eq!(held, ["a", "b"], "an unreadable review lets nothing go");
    hold(&mut held, "b", false, true);
    assert_eq!(held, ["a"]);
}
