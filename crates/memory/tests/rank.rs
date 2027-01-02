//! Ranking, decay, the prompt section and the agent files, from the old
//! daemon's `rank.test.ts`, `render.test.ts`, `decay.test.ts` and
//! `claudeFiles.test.ts`.

use memory::decay::{DAY_MS, Decay, decay};
use memory::files::{parse_entry, read_index, render_entry, render_index};
use memory::model::{Entry, Kind, Scope, Status, Trust, handle};
use memory::rank::{Context, Ranked, compare, query_terms, rank, reaches, specificity};
use memory::render::section;

const AT: i64 = 1_788_220_800_000; // 2026-09-01

fn entry(n: u32) -> Entry {
    let id = format!("mem-{n:016x}");
    Entry {
        handle: handle(&id),
        id,
        scope: Scope::Team,
        kind: Kind::Fact,
        title: format!("entry {n}"),
        body: String::new(),
        milestone: None,
        applies_to: vec![],
        project: None,
        author: "run:r-1".into(),
        trust: Trust::Agent,
        status: Status::Active,
        reason: None,
        pinned: false,
        supersedes: None,
        superseded_by: None,
        origin: None,
        proposal: None,
        decided_by: None,
        rev: 1,
        created_ms: AT,
        updated_ms: AT,
    }
}

fn ctx() -> Context {
    Context {
        task: Some("t-1a2b3c".into()),
        milestone: Some("e-000001".into()),
        project: Some("p-1".into()),
    }
}

fn ranked(e: &Entry) -> Ranked<'_> {
    Ranked {
        entry: e,
        matched: false,
        score: 0,
        last_use: e.updated_ms,
    }
}

/// The titles of `entries` in rank order.
fn order(entries: &[Entry], tweak: impl Fn(&mut Ranked<'_>)) -> Vec<String> {
    let mut list: Vec<Ranked<'_>> = entries.iter().map(ranked).collect();
    list.iter_mut().for_each(&tweak);
    list.sort_by(|a, b| compare(a, b, &ctx()));
    list.iter().map(|r| r.entry.title.clone()).collect()
}

fn named(n: u32, title: &str, f: impl FnOnce(&mut Entry)) -> Entry {
    let mut e = entry(n);
    e.title = title.into();
    f(&mut e);
    e
}

#[test]
fn the_rank_order_matches_the_old_fixtures() {
    let pinned = named(1, "pinned-fact", |e| e.pinned = true);
    let hazard = named(2, "hazard", |e| e.kind = Kind::Hazard);
    assert_eq!(
        order(&[hazard.clone(), pinned], |_| {}),
        ["pinned-fact", "hazard"]
    );
    let decision = named(3, "decision", |e| e.kind = Kind::Decision);
    let task_fact = named(4, "task-fact", |e| e.applies_to = vec!["t-1a2b3c".into()]);
    assert_eq!(
        order(&[task_fact.clone(), decision], |_| {}),
        ["decision", "task-fact"]
    );
    let milestone = named(5, "milestone-fact", |e| {
        e.milestone = Some("e-000001".into());
    });
    let wide = named(6, "wide", |_| {});
    assert_eq!(
        order(&[wide, milestone, task_fact], |_| {}),
        ["task-fact", "milestone-fact", "wide"]
    );
    let strong = named(7, "strong", |_| {});
    let weak = named(8, "weak", |_| {});
    let none = named(9, "unmatched", |_| {});
    let scores = |r: &mut Ranked<'_>| match r.entry.title.as_str() {
        "strong" => (r.matched, r.score) = (true, -9),
        "weak" => (r.matched, r.score) = (true, -1),
        _ => {}
    };
    assert_eq!(
        order(&[none, weak, strong], scores),
        ["strong", "weak", "unmatched"]
    );
    let human = named(10, "human", |e| e.trust = Trust::Human);
    let confirmed = named(11, "confirmed", |e| e.trust = Trust::Confirmed);
    let agent = named(12, "agent", |_| {});
    assert_eq!(
        order(&[agent, confirmed, human], |_| {}),
        ["human", "confirmed", "agent"]
    );
    let old = named(13, "old", |_| {});
    let recalled = named(14, "recalled", |_| {});
    let recent = |r: &mut Ranked<'_>| {
        if r.entry.title == "recalled" {
            r.last_use = AT + 19 * DAY_MS;
        }
    };
    assert_eq!(order(&[old, recalled], recent), ["recalled", "old"]);
}

#[test]
fn reach_narrows_by_milestone_task_and_project() {
    let c = ctx();
    assert!(!reaches(
        &named(1, "x", |e| e.milestone = Some("e-000009".into())),
        &c
    ));
    assert!(!reaches(
        &named(1, "x", |e| e.applies_to = vec!["t-ffffff".into()]),
        &c
    ));
    let personal = |p: Option<&str>| {
        named(1, "x", |e| {
            e.scope = Scope::Personal;
            e.project = p.map(str::to_owned);
        })
    };
    assert!(!reaches(&personal(Some("p-9")), &c));
    assert!(reaches(&personal(None), &c));
    let anywhere = Context::default();
    let narrow = named(1, "x", |e| e.milestone = Some("e-000001".into()));
    assert!(reaches(&narrow, &anywhere));
    assert_eq!(specificity(&narrow, &anywhere), 1);
    let as_task = Context {
        task: Some("e-000001".into()),
        ..Context::default()
    };
    assert!(reaches(&narrow, &as_task));
    assert_eq!(specificity(&narrow, &as_task), 2);
}

#[test]
fn query_terms_drop_short_words_and_stopwords() {
    assert_eq!(
        query_terms("Use the pnpm build, and THE pnpm cache in a db", 32),
        ["pnpm", "build", "cache"]
    );
    assert_eq!(query_terms(&"word ".repeat(10), 32), ["word"]);
}

#[test]
fn unused_entries_go_stale_then_expire_unless_exempt() {
    let e = entry(1);
    assert_eq!(decay(&e, AT, AT + 59 * DAY_MS), Decay::Fresh);
    assert_eq!(decay(&e, AT, AT + 61 * DAY_MS), Decay::Stale);
    assert_eq!(decay(&e, AT, AT + 200 * DAY_MS), Decay::Expired);
    assert_eq!(
        decay(&e, AT + 190 * DAY_MS, AT + 200 * DAY_MS),
        Decay::Fresh
    );
    let rule = named(2, "rule", |e| {
        e.kind = Kind::Constraint;
        e.trust = Trust::Human;
    });
    assert_eq!(decay(&rule, AT, AT + 400 * DAY_MS), Decay::Fresh);
    assert_eq!(
        decay(&e, AT + 10 * DAY_MS, AT),
        Decay::Fresh,
        "a future use counts as now"
    );
}

#[test]
fn the_prompt_stops_at_the_first_line_that_does_not_fit() {
    let c = ctx();
    let entries = [
        named(1, "first", |_| {}),
        named(2, &"x".repeat(190), |_| {}),
        named(3, &"y".repeat(190), |_| {}),
        named(4, "short", |_| {}),
    ];
    let list: Vec<Ranked<'_>> = entries.iter().map(ranked).collect();
    let out = section(&list, &c, true, 200);
    assert_eq!(out.shown.len(), 2);
    assert_eq!(out.omitted, 2);
    let text = out.text.unwrap();
    assert!(
        text.ends_with("(2 more not shown; memory_search finds them)"),
        "{text}"
    );
    assert!(text.len() <= 600);
    assert_eq!(section(&list, &c, true, 4000).shown.len(), 4);
    assert_eq!(section(&[], &c, true, 1000).text, None);
}

#[test]
fn prompt_lines_carry_their_tags() {
    let c = ctx();
    let hazard = named(1, "pnpm 11 ignores onlyBuiltDependencies", |e| {
        e.kind = Kind::Hazard;
        e.milestone = Some("e-000001".into());
    });
    let pref = named(2, "terse comments", |e| {
        e.kind = Kind::Preference;
        e.scope = Scope::Personal;
        e.trust = Trust::Human;
    });
    let list = rank([(&hazard, AT), (&pref, AT)].into_iter(), &c, &[]);
    let text = section(&list, &c, true, 1000).text.unwrap();
    assert!(text.contains(&format!(
        "- hazard · milestone · unreviewed: pnpm 11 ignores onlyBuiltDependencies ({})",
        hazard.handle
    )));
    assert!(text.contains("- preference · you: terse comments"));
}

#[test]
fn without_tools_hazards_show_their_body_escaped() {
    let c = ctx();
    let hazard = named(1, "h", |e| {
        e.kind = Kind::Hazard;
        e.body = format!("# not a heading\n{}", "z".repeat(400));
    });
    let list = rank([(&hazard, AT)].into_iter(), &c, &[]);
    let text = section(&list, &c, false, 1000).text.unwrap();
    assert!(text.contains("\n  \\# not a heading\n  zzz"));
    assert!(!text.contains("memory_read"));
}

#[test]
fn an_entry_file_round_trips_its_title_and_body() {
    let e = named(1, "Run proto use first: it pins pnpm", |e| {
        e.body = "# not a heading\n~~~~ nor a fence\n\\# already escaped\nplain line".into();
    });
    let text = render_entry(&e);
    assert!(text.starts_with(&format!(
        "---\nname: {}\ndescription: \"Run proto use first: it pins pnpm\"\nmetadata:\n  node_type: memory\n  type: project\n  dispatch:\n    handle: \"{}\"",
        e.id, e.handle
    )));
    assert!(text.contains("\n\\# not a heading\n\\~~~~ nor a fence\n"));
    let back = parse_entry(&text, &format!("{}.md", e.id), None);
    assert_eq!(back.title, e.title);
    assert_eq!(back.body, e.body);
    let touched = text.replace("rev: 1", "rev: 7");
    assert_eq!(
        parse_entry(&touched, "x.md", None).body,
        e.body,
        "frontmatter is not content"
    );
}

#[test]
fn a_file_without_frontmatter_is_a_fact_titled_by_its_first_line() {
    let p = parse_entry("\u{feff}Remember proto\r\nmore\n", "note.md", None);
    assert_eq!(
        (p.title.as_str(), p.body.as_str(), p.kind),
        ("Remember proto", "Remember proto\nmore", Kind::Fact)
    );
    let typed = parse_entry(
        "---\ntype: user\ndescription: Be terse\n---\nbody\n",
        "n.md",
        Some("link"),
    );
    assert_eq!(
        (typed.title.as_str(), typed.kind),
        ("Be terse", Kind::Preference)
    );
    let broken = parse_entry("---\nkey: [unclosed\n---\nbody\n", "b.md", None);
    assert_eq!(
        broken.title, "key: [unclosed",
        "unreadable frontmatter is body"
    );
    let long = parse_entry(&"line\n".repeat(3000), "l.md", None);
    assert!(long.body.ends_with("long-form belongs in Docs]"));
    assert_eq!(long.full_body.len(), "line\n".repeat(3000).trim_end().len());
}

#[test]
fn memory_md_names_files_and_its_loose_lines_become_entries() {
    let e = named(1, "hostile [x](evil.md) # title", |_| {});
    let index = render_index(&[&e], 3000);
    assert!(index.contains(&format!(
        "- [hostile \\[x\\](evil.md) # title]({}.md) — fact · unreviewed",
        e.id
    )));
    let files = vec![format!("{}.md", e.id)];
    let (titles, loose) = read_index(
        &format!("{index}- remember to run proto use first\n- [stale link](gone.md) — fact\n"),
        &files,
    );
    assert_eq!(titles[&files[0]], "hostile [x](evil.md) # title");
    assert_eq!(
        loose,
        ["remember to run proto use first", "stale link — fact"]
    );
}

#[test]
fn what_is_remembered_keeps_its_order_shows_its_words_and_says_what_is_left_out() {
    use memory::render::remembered;
    assert_eq!(remembered(&[], 1000), None);
    let entries: Vec<Entry> = (1..=8)
        .map(|n| {
            named(n, &format!("habit {n}"), |e| {
                e.body = format!("line one\n## {}", "x".repeat(400));
            })
        })
        .collect();
    let list: Vec<Ranked<'_>> = entries.iter().map(ranked).collect();
    let text = remembered(&list, 400).unwrap();
    assert!(text.len() <= 1200, "{}", text.len());
    let first = format!("- habit 1 ({}): line one ## xxx", entries[0].handle);
    assert!(text.contains(&first), "a body stays on its line: {text}");
    assert!(text.contains("x…\n- habit 2 ("), "{text}");
    assert!(
        text.ends_with("more not shown; memory_search finds them)"),
        "{text}"
    );
}
